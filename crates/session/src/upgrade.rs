//! The session watches one source. It publishes the installed and chosen
//! source beside the offer, including when there is nothing to install.
//! About Olo sends a choice through the same file and signal as
//! olo-session upgrade. New requests identify the offer they reviewed.

use olo_protocol::updates::{self, Action, Request, Source, SourceState};
use std::{
    io::BufRead as _,
    os::{
        fd::AsRawFd,
        unix::{fs::PermissionsExt, process::CommandExt as _},
    },
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant, SystemTime},
};

use serde::{Deserialize, Serialize};

/// How often to look.
const EVERY: Duration = Duration::from_secs(3);
/// A program modified more recently than this may still be being linked.
const SETTLE: Duration = Duration::from_secs(3);

/// Programs Olo no longer has, which an upgrade takes away from the
/// install directory (a build tree may still hold their last build:
/// cargo leaves what it no longer makes). Olo Suggestions, folded into
/// Olo Doctor (2026-11-14); Smart Tiling, removed (2026-11-17).
/// tools/install-session.sh has the same list.
pub const RETIRED: &[&str] = &["olo-suggestions", "olo-smart-tile"];

/// What Deskbar reads.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Available {
    /// The build's programs that would change, by name.
    pub programs: Vec<String>,
    /// Upgrading was asked for while a build was running: it happens
    /// once the build has finished.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waiting: bool,
    /// When the build's newest program on offer was made (seconds since
    /// the epoch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_made: Option<u64>,
    /// A release of Olo newer than what's installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<ReleaseOffer>,
    /// A release being installed: at what, and how far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installing: Option<Installing>,
    /// Why the last release's install didn't go through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
}

/// A release on offer, as `olo-release latest` says it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReleaseOffer {
    /// "2026.11.17-4e8d72a5", and its title ("Olo 2026.11.17").
    pub version: String,
    pub title: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub checksum: Option<String>,
    /// When what it holds was made (its commit's time).
    pub made: u64,
    /// What installing it downloads.
    pub download_bytes: u64,
    /// Concise plain-text summary from the release notes, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Fork repository (`owner/name`) when monitoring a fork; None for official.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

/// How far a release's install has got.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Installing {
    pub version: String,
    /// "downloading", "unpacking" or "installing".
    pub doing: String,
    pub fraction: f32,
}

/// Which upgrade the person chose, where both are on offer; or, from
/// About Olo, to ask GitHub now, or to install a release by its tag (an
/// older one too).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    Offered,
    Build,
    Release,
    Check,
    Tag(String),
    Request(Request),
}

impl Choice {
    /// As it is written for us to read (`choice_path`): "build",
    /// "release", "check", "release:TAG".
    pub fn said(&self) -> String {
        match self {
            Choice::Offered => "offered".into(),
            Choice::Request(r) => serde_json::to_string(r).expect("update request"),
            Choice::Build => "build".into(),
            Choice::Release => "release".into(),
            Choice::Check => "check".into(),
            Choice::Tag(t) => format!("release:{t}"),
        }
    }

    pub fn read(said: &str) -> Option<Choice> {
        match said.trim() {
            s if s.starts_with('{') => serde_json::from_str(s).ok().map(Choice::Request),
            "offered" => Some(Choice::Offered),
            "build" => Some(Choice::Build),
            "release" => Some(Choice::Release),
            "check" => Some(Choice::Check),
            s => s.strip_prefix("release:").filter(|t| is_tag(t)).map(|t| Choice::Tag(t.to_owned())),
        }
    }
}

/// Whether `t` could be a release's tag ("v2026.11.24.2"): what is passed
/// on to `olo-release install --tag`.
pub fn is_tag(t: &str) -> bool {
    !t.is_empty() && t.len() <= 64 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// What GitHub last said of Olo's releases, as the session heard it, for
/// About Olo ("up to date", or what is newer): kept apart from Deskbar's
/// file, which offers what it holds.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Heard {
    /// When (seconds since the epoch).
    pub at: u64,
    /// The newest release: its title, tag and version.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub version: String,
    /// Newer than what's installed.
    #[serde(default)]
    pub newer: bool,
    /// Concise plain-text summary from the release notes, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// When what it holds was made (its commit's time, or published time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made: Option<u64>,
    /// What installing it downloads, in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_bytes: Option<u64>,
    /// Fork repository (`owner/name`) asked, or None for official.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Why GitHub couldn't be asked, where it couldn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Asking now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asking: bool,
}

/// Where the session says what it last heard (`Heard`).
pub fn heard_path(display: &str) -> PathBuf {
    olo_xdg::state_runtime_dir().join(format!("upgrade-releases-{display}.json"))
}

pub fn state_path(display: &str) -> PathBuf {
    olo_xdg::state_runtime_dir().join(format!("upgrade-{display}.json"))
}

/// Where Deskbar (or `olo-session upgrade build|release`) says which,
/// before it signals us: "build" or "release".
pub fn choice_path(display: &str) -> PathBuf {
    olo_xdg::state_runtime_dir().join(format!("upgrade-choice-{display}"))
}

/// A read or a failed write never sends the install signal. Write even
/// the default choice so a second signal cannot reuse an earlier offer.
pub fn submit(display: &str, args: &[String]) -> Result<bool, String> {
    let state = || -> Result<SourceState, String> {
        let bytes = std::fs::read(state_path(display).with_extension("source.json")).map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    };
    let choice = match args {
        [] => Choice::Offered,
        [cmd] if cmd == "source" => {
            println!("{}", serde_json::to_string(&state()?).unwrap());
            return Ok(false);
        }
        [cmd, name] if cmd == "use" => {
            let source = match name.as_str() {
                "official" => Source::official(),
                path if Path::new(path).is_absolute() => Source::Folder(path.into()),
                repo => Source::Repository(updates::parse_repo(repo).map_err(|e| e.message())?),
            };
            Choice::Request(Request { generation: state()?.generation, action: Action::Use(source) })
        }
        [arg] => Choice::read(arg).ok_or("unknown upgrade request")?,
        _ => return Err("expected one upgrade choice".into()),
    };
    updates::write_atomic(&choice_path(display), choice.said().as_bytes()).map_err(|e| e.to_string())?;
    Ok(true)
}

/// The choice said for this upgrade, taken (read once).
pub fn chosen(display: &str) -> Option<Choice> {
    take_choice(&choice_path(display))
}

fn take_choice(path: &Path) -> Option<Choice> {
    let said = std::fs::read_to_string(path).ok()?;
    let _ = std::fs::remove_file(&path);
    Choice::read(&said)
}

/// When the session first asks GitHub, and then how often.
const RELEASES_FIRST: Duration = Duration::from_secs(120);
// (Every hour: releases come after each feature now, and GitHub lets an
// address ask 60 times an hour. It was every six.)
const RELEASES_EVERY: Duration = Duration::from_secs(3600);
/// After a question that went unanswered (offline, GitHub down).
const RELEASES_AGAIN: Duration = Duration::from_secs(1800);

/// What's known of Olo's releases, and the one being installed.
struct Releases {
    /// When to ask GitHub next.
    next: Instant,
    /// `olo-release latest`'s answer, on its way, with the fork it asked
    /// (`None` for the official repository).
    asking: Option<(Option<String>, mpsc::Receiver<serde_json::Value>)>,
    offer: Option<ReleaseOffer>,
    /// `olo-release install`'s words, as they come, and the last.
    installing: Option<(mpsc::Receiver<serde_json::Value>, Installing)>,
    failed: Option<String>,
    /// What an install put in place, for the session to finish
    /// (`release_installed`).
    installed: Option<Vec<String>>,
}

pub struct Watcher {
    real: bool,
    source: SourceState,
    testing: Option<(String, mpsc::Receiver<serde_json::Value>)>,
    /// The build tree, for an install made from one.
    from: Option<PathBuf>,
    to: PathBuf,
    state: PathBuf,
    pending: Vec<String>,
    build_made: Option<u64>,
    last: Option<Instant>,
    /// Asked to upgrade while a build was running.
    wanted: bool,
    /// Olo's releases, for the person's session.
    releases: Option<Releases>,
    /// Where what GitHub last said goes (`heard_path`).
    heard: PathBuf,
    /// Where update settings (fork repository choice) are kept.
    settings: PathBuf,
}

impl Watcher {
    /// Watch for programs newer than ours (in `to`): in the tree they're
    /// built in, if we know where; and, for the person's own session
    /// (`releases`), Olo's releases. None for a development session (run
    /// from the build tree itself), or with nothing to watch.
    pub fn new(to: &Path, display: &str, releases: bool) -> Option<Watcher> {
        Self::with_paths(to, releases, || (state_path(display), heard_path(display), olo_protocol::updates::UpdateSettings::path()))
    }

    // Resolve the files only for a session that has something to watch.
    fn with_paths(to: &Path, releases: bool, paths: impl FnOnce() -> (PathBuf, PathBuf, PathBuf)) -> Option<Watcher> {
        let policy = updates::sources(to, releases);
        if policy.build.is_none() && !policy.releases {
            return None;
        }
        let (state, heard, settings) = paths();
        let mut w = Watcher {
            real: releases,
            source: SourceState::default(),
            testing: None,
            from: None,
            to: to.to_owned(),
            state,
            pending: Vec::new(),
            build_made: None,
            last: None,
            wanted: false,
            releases: None,
            heard,
            settings,
        };
        w.select(policy.resolve(to, &w.settings, releases));
        Some(w)
    }

    fn select(&mut self, mut source: SourceState) {
        source.generation = updates::nonce().to_string();
        self.from = source.selected.as_ref().and_then(Source::folder).map(PathBuf::from);
        self.source = source;
        self.testing = None;
        self.last = None;
        self.pending.clear();
        self.build_made = None;
        self.wanted = false;
        // Dropping the old receiver discards even a late reply from the
        // same repository after switching away and back.
        self.releases = self.repository().map(|_| Releases { next: Instant::now() + RELEASES_FIRST, asking: None, offer: None, installing: None, failed: None, installed: None });
        let heard = std::fs::read(&self.heard).ok().and_then(|bytes| serde_json::from_slice::<Heard>(&bytes).ok());
        if self.releases.is_none() || heard.is_some_and(|h| h.asking || h.repo != self.configured_fork()) {
            let _ = std::fs::remove_file(&self.heard);
        } else {
            settle_heard(&self.heard, &self.to);
        }
        self.publish();
    }

    fn repository(&self) -> Option<&str> {
        self.source.selected.as_ref()?.repository()
    }

    fn configured_fork(&self) -> Option<String> {
        self.repository().filter(|s| !updates::is_official_repo(s)).map(str::to_owned)
    }

    fn resolve(&self) -> SourceState {
        updates::sources(&self.to, self.real).resolve(&self.to, &self.settings, self.real)
    }

    fn refresh_source(&mut self) -> bool {
        if !self.real || self.releases.as_ref().is_some_and(|r| r.installing.is_some()) {
            return false;
        }
        let source = self.resolve();
        if source.selected == self.source.selected && source.installation == self.source.installation {
            return false;
        }
        self.select(source);
        true
    }

    fn problem(&mut self, why: &str) {
        self.source.problem = Some(why.to_owned());
        self.publish();
    }

    fn request(&mut self, request: Request) -> Vec<String> {
        if request.generation != self.source.generation || self.source.generation.is_empty() {
            self.problem("changed");
            return vec![];
        }
        match request.action {
            Action::Use(next) => {
                if !self.source.allows(&next, &self.to) {
                    self.problem("save");
                } else if let Some(repo) = next.repository().filter(|r| !updates::is_official_repo(r)) {
                    // The first check doubles as the session's validation,
                    // including for requests from the command line.
                    if let Some(rx) = run_release(&self.to, &["latest", "--repo", repo, "--check-source"]) {
                        self.testing = Some((repo.to_owned(), rx));
                        self.source.problem = None;
                        self.source.checking = true;
                        self.publish();
                    } else {
                        self.problem("repo");
                    }
                } else if let Some(path) = next.folder()
                    && updates::check_folder(path, &self.to).is_err()
                {
                    self.problem("folder");
                } else if self.save(next) {
                    self.install(Some(Choice::Check));
                }
            }
            Action::Build(key) => {
                if let Some(from) = self.from.clone()
                    && self.source.build.as_ref() == Some(&key)
                    && !self.pending.is_empty()
                    && !building(&from)
                    && updates::check_folder(&from, &self.to).is_ok()
                    && let Some(programs) = self.candidates(&from)
                    && programs == self.pending
                    && build_key(&from, &programs).as_ref() == Some(&key)
                {
                    return self.put_build(&from, programs);
                }
                self.last = None;
                self.problem("changed");
            }
            Action::Release { tag, version, checksum } => {
                if !is_tag(&tag) || version.is_empty() || checksum.is_none() || self.repository().is_none() {
                    self.problem("changed");
                } else {
                    self.install_release_tagged(&tag, Some((&version, checksum.as_deref())));
                }
            }
        }
        Vec::new()
    }

    fn save(&mut self, next: Source) -> bool {
        if self.source.remember(&self.to, &self.settings, next).is_err() {
            self.problem("save");
            return false;
        }
        self.select(self.resolve());
        true
    }

    fn finish_probe(&mut self) {
        let Some((repo, rx)) = self.testing.take() else { return };
        let result = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                self.testing = Some((repo, rx));
                return;
            }
            other => other.ok(),
        };
        self.source.checking = false;
        if self.refresh_source() {
            return;
        }
        let Some(answer) = result.filter(|v| {
            v["repo"].as_str().is_some_and(|name| name.eq_ignore_ascii_case(&repo))
                && v["checksum"].is_string()
                && v["version"].as_str().is_some_and(|s| !s.is_empty())
                && v["tag"].as_str().is_some_and(is_tag)
        }) else {
            self.problem("repo");
            return;
        };
        if self.save(Source::Repository(repo.clone()))
            && let Some(r) = self.releases.as_mut()
        {
            let (tx, rx) = mpsc::channel();
            let _ = tx.send(answer);
            r.asking = Some((Some(repo), rx));
            r.next = Instant::now() + RELEASES_EVERY;
        }
    }

    fn candidates(&self, from: &Path) -> Option<Vec<String>> {
        // A switch to an older build still has to replace the current
        // programs. Inside one tree, keep the ordinary incremental check.
        candidates(from, &self.to, self.real && self.source.installed != self.source.selected)
    }

    /// Look again (now and then), and tell Deskbar if what's on offer
    /// changed; true when an upgrade asked for during a build can go
    /// ahead now that it has finished.
    pub fn check(&mut self) -> bool {
        if self.real && self.last.is_none_or(|t| t.elapsed() >= EVERY) && !self.source.still_installed(&self.to) {
            self.refresh_source();
        }
        self.finish_probe();
        if self.check_releases() {
            self.publish();
        }
        if self.last.is_some_and(|t| t.elapsed() < EVERY) {
            return false;
        }
        let forced = self.last.is_none();
        self.last = Some(Instant::now());
        let Some(from) = self.from.clone() else { return false };
        let programs = (!building(&from)).then(|| self.candidates(&from)).flatten();
        let key = programs.as_ref().filter(|p| !p.is_empty()).and_then(|p| build_key(&from, p));
        let unavailable = self.real
            && (!from.is_dir() || (programs.is_some() && (forced || self.source.build != key || self.source.problem.as_deref() == Some("missing")) && updates::check_folder(&from, &self.to).is_err()));
        if unavailable || programs.is_none() {
            if forced || !self.pending.is_empty() || unavailable && self.source.problem.as_deref() != Some("missing") {
                self.pending.clear();
                self.source.build = None;
                self.build_made = None;
                if unavailable {
                    self.source.problem = Some("missing".into());
                }
                self.publish();
            }
            return false;
        }
        let now = programs.unwrap_or_default();
        if forced || now != self.pending || key != self.source.build || self.source.problem.as_deref() == Some("missing") {
            self.build_made = made_of(&from, &now);
            self.source.build = key;
            self.source.checked = Some((updates::nonce() / 1_000_000_000) as u64);
            if self.source.problem.as_deref() == Some("missing") {
                self.source.problem = None;
            }
            self.pending = now;
            self.publish();
        }
        std::mem::take(&mut self.wanted)
    }

    /// What GitHub said, and how an install goes: whether what's on
    /// offer changed. Asks again when it's time (no more than reading
    /// two channels otherwise: nothing waits).
    fn check_releases(&mut self) -> bool {
        let to = self.to.clone();
        let wanted_fork = self.configured_fork();
        let Some(r) = self.releases.as_mut() else { return false };
        let mut changed = false;
        if let Some((asked_fork, rx)) = r.asking.take() {
            match rx.try_recv() {
                Ok(v) => {
                    if asked_fork != wanted_fork || v["repo"].as_str().is_some_and(|repo| !repo.eq_ignore_ascii_case(wanted_fork.as_deref().unwrap_or(updates::OFFICIAL_REPO))) {
                        // Settings switched repository while this check was in flight;
                        // discard stale result and check the active repository at once.
                        r.next = Instant::now();
                    } else {
                        let at = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                        let text = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
                        let summary = v["summary"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
                        let made = v["made"].as_u64();
                        let download_bytes = v["download_bytes"].as_u64();
                        let heard = Heard {
                            at,
                            title: text("title"),
                            tag: text("tag"),
                            version: text("version"),
                            newer: v["newer"].as_bool().unwrap_or(false),
                            summary: summary.clone(),
                            made,
                            download_bytes,
                            repo: asked_fork.clone(),
                            error: v["error"].as_str().map(str::to_owned),
                            asking: false,
                        };
                        write_heard(&self.heard, &heard);
                        if let Some(e) = v["error"].as_str() {
                            changed |= r.offer.take().is_some();
                            crate::log(format!("couldn't ask GitHub for Olo's releases: {e}"));
                            r.next = Instant::now() + RELEASES_AGAIN;
                        } else {
                            let offer = (heard.newer || (self.source.installed.as_ref().and_then(Source::folder).is_some() && !heard.version.is_empty())).then(|| ReleaseOffer {
                                version: v["version"].as_str().unwrap_or_default().to_owned(),
                                tag: text("tag"),
                                checksum: v["checksum"].as_str().map(str::to_owned),
                                title: v["title"].as_str().unwrap_or_default().to_owned(),
                                made: made.unwrap_or(0),
                                download_bytes: download_bytes.unwrap_or(0),
                                summary,
                                repo: asked_fork,
                            });
                            if offer != r.offer {
                                match &offer {
                                    Some(o) => crate::log(format!("a newer release of Olo is available: {} ({})", o.title, o.version)),
                                    None => crate::log("no release of Olo newer than this one"),
                                }
                                r.offer = offer;
                                changed = true;
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    changed |= r.offer.take().is_some();
                    if asked_fork != wanted_fork {
                        r.next = Instant::now();
                    } else {
                        r.next = Instant::now() + RELEASES_AGAIN;
                        let at = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                        write_heard(&self.heard, &Heard { at, repo: asked_fork, error: Some("olo-release stopped before it had answered".into()), ..Heard::default() });
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    r.asking = Some((asked_fork, rx));
                }
            }
        }
        if let Some((rx, now)) = r.installing.as_mut() {
            let mut finished: Option<Result<Vec<String>, String>> = None;
            loop {
                match rx.try_recv() {
                    Ok(v) => {
                        if let Some(e) = v["error"].as_str() {
                            finished = Some(Err(e.to_owned()));
                        } else if let Some(list) = v["installed"].as_array() {
                            finished = Some(Ok(list.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect()));
                        } else if let Some(doing) = v["doing"].as_str() {
                            *now = Installing { version: now.version.clone(), doing: doing.to_owned(), fraction: v["fraction"].as_f64().unwrap_or(0.0) as f32 };
                            changed = true;
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        finished.get_or_insert_with(|| Err("olo-release stopped before it had finished".into()));
                        break;
                    }
                }
            }
            if let Some(f) = finished {
                let version = now.version.clone();
                r.installing = None;
                changed = true;
                match f {
                    Ok(done) => {
                        crate::log(format!("installed release {version}: {} programs changed", done.len()));
                        r.offer = None;
                        r.failed = None;
                        r.installed = Some(done);
                        // (Asked again soon: what's installed now.)
                        r.next = Instant::now() + RELEASES_FIRST;
                    }
                    Err(e) => {
                        crate::log(format!("couldn't install release {version}: {e}"));
                        r.failed = Some(e);
                    }
                }
            }
        }
        if r.asking.is_none() && r.installing.is_none() && Instant::now() >= r.next {
            r.next = Instant::now() + RELEASES_EVERY;
            let args = ["latest", "--repo", wanted_fork.as_deref().unwrap_or(updates::OFFICIAL_REPO)];
            let rx = run_release(&to, &args);
            let asking_now = rx.is_some();
            if !asking_now {
                r.failed = Some("olo-release isn't installed beside the session".into());
                changed = true;
            }
            r.asking = rx.map(|rx| (wanted_fork.clone(), rx));
            // (Said, so About Olo shows it's asking.)
            let mut was: Heard = std::fs::read(&self.heard).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            if was.repo != wanted_fork {
                was = Heard { repo: wanted_fork, ..Heard::default() };
            }
            was.asking = asking_now;
            write_heard(&self.heard, &was);
        }
        changed
    }

    /// What installing a release put in place, once it has: the programs
    /// that changed, for the session to switch to (as after a build's).
    pub fn release_installed(&mut self) -> Option<Vec<String>> {
        let done = self.releases.as_mut()?.installed.take()?;
        self.refresh_source();
        Some(done)
    }

    fn publish(&self) {
        let r = self.releases.as_ref();
        let release = r.and_then(|r| r.offer.clone());
        let installing = r.and_then(|r| r.installing.as_ref().map(|(_, i)| i.clone()));
        let failed = r.and_then(|r| r.failed.clone());
        if !self.source.generation.is_empty() {
            let _ = updates::write_atomic(&self.state.with_extension("source.json"), &serde_json::to_vec(&self.source).unwrap());
        }
        if self.pending.is_empty() && !self.wanted && release.is_none() && installing.is_none() && failed.is_none() {
            let _ = std::fs::remove_file(&self.state);
            return;
        }
        if self.wanted {
            crate::log("upgrading once the build has finished");
        } else if !self.pending.is_empty() && installing.is_none() {
            crate::log(format!("upgrade available: {}", self.pending.join(", ")));
        }
        let available = Available { programs: self.pending.clone(), waiting: self.wanted, build_made: self.build_made, release, installing, failed };
        let mut json = serde_json::to_value(available).unwrap();
        json["generation"] = self.source.generation.clone().into();
        json["selected"] = serde_json::to_value(&self.source.selected).unwrap();
        let json = json.to_string();
        let tmp = self.state.with_extension("new");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &self.state);
        }
    }

    /// The build tree it installs from and the directory it installs to
    /// (none for an install without a tree).
    pub fn paths(&self) -> Option<(PathBuf, PathBuf)> {
        Some((self.from.clone()?, self.to.clone()))
    }

    /// Upgrade as `choice` says (none said: the build, if it has
    /// anything newer, else the release on offer). A build's programs are
    /// installed now, and returned; a release's install is started, and
    /// what it put in place comes later (`release_installed`).
    pub fn install(&mut self, choice: Option<Choice>) -> Vec<String> {
        if self.testing.is_some() || self.releases.as_ref().is_some_and(|r| r.installing.is_some()) {
            return vec![];
        }
        if self.refresh_source() && choice != Some(Choice::Check) {
            self.problem("changed");
            return vec![];
        }
        let offered = self.releases.as_ref().and_then(|r| r.offer.clone());
        let release = match choice {
            Some(Choice::Release) => true,
            Some(Choice::Build) => false,
            Some(Choice::Request(request)) => return self.request(request),
            Some(Choice::Check) => {
                self.last = None;
                self.source.problem = None;
                if let Some(r) = self.releases.as_mut() {
                    r.next = Instant::now();
                    r.failed = None;
                }
                self.publish();
                return Vec::new();
            }
            Some(Choice::Tag(tag)) => {
                self.install_release_tagged(&tag, None);
                return Vec::new();
            }
            None | Some(Choice::Offered) => self.pending.is_empty() && !self.wanted && offered.is_some(),
        };
        if release {
            if let Some(offer) = offered {
                self.install_release_tagged(&offer.tag, Some((&offer.version, offer.checksum.as_deref())));
            }
            return Vec::new();
        }
        let Some(from) = self.from.clone() else {
            crate::log("nothing to upgrade from: no build tree");
            return Vec::new();
        };
        self.install_build(&from)
    }

    /// `olo-release install --tag TAG`: a release chosen in About Olo,
    /// an older one too.
    fn install_release_tagged(&mut self, tag: &str, expected: Option<(&str, Option<&str>)>) {
        let to = self.to.clone();
        let fork = self.configured_fork();
        let Some(r) = self.releases.as_mut() else {
            crate::log("not looking at releases here");
            return;
        };
        if r.installing.is_some() {
            crate::log("a release is being installed already");
            return;
        }
        let mut args = vec!["install"];
        if !tag.is_empty() {
            args.extend(["--tag", tag]);
        }
        if let Some((version, checksum)) = expected {
            args.extend(["--expect-version", version]);
            if let Some(sum) = checksum {
                args.extend(["--expect-checksum", sum]);
            }
        }
        if let Some(fork) = fork.as_deref() {
            args.extend(["--repo", fork]);
        }
        for name in RETIRED {
            args.extend(["--retire", name]);
        }
        match run_release(&to, &args) {
            Some(rx) => {
                crate::log(format!("installing release {tag}, as chosen"));
                r.failed = None;
                r.installing = Some((rx, Installing { version: expected.map_or(tag, |(v, _)| v).to_owned(), doing: "downloading".into(), fraction: 0.0 }));
            }
            None => r.failed = Some("olo-release isn't installed beside the session".into()),
        }
        self.publish();
    }

    /// The build's newer programs installed; the programs that were.
    fn install_build(&mut self, from: &Path) -> Vec<String> {
        if building(from) {
            // Asked for now, done when it has finished (`check`), and
            // said so meanwhile.
            crate::log("a build is still running; upgrading as soon as it has finished");
            self.wanted = true;
            self.publish();
            return Vec::new();
        }
        self.wanted = false;
        if self.real && updates::check_folder(from, &self.to).is_err() {
            self.problem("missing");
            return Vec::new();
        }
        let programs = self.candidates(from).unwrap_or_default();
        self.put_build(from, programs)
    }

    fn put_build(&mut self, from: &Path, programs: Vec<String>) -> Vec<String> {
        let mut done = Vec::new();
        for name in &programs {
            match install(&from.join(name), &self.to, name) {
                Ok(()) => done.push(name.clone()),
                Err(e) => crate::log(format!("could not install {name}: {e}")),
            }
        }
        crate::log(format!("installed {} of {} upgraded programs", done.len(), programs.len()));
        for name in RETIRED {
            match std::fs::remove_file(self.to.join(name)) {
                Ok(()) => crate::log(format!("removed {name}: Olo no longer has it")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => crate::log(format!("could not remove {name}, which Olo no longer has: {e}")),
            }
        }
        // New and redrawn icons come with them (a new panel's, say).
        let synced = sync_all_data(from, &self.to);
        if self.real && !programs.is_empty() {
            if done.len() == programs.len() && synced {
                let share = self.to.parent().unwrap().join("share/olo");
                if record_build(&share, from).is_ok() {
                    self.select(self.resolve());
                } else {
                    self.problem("save");
                }
            } else {
                self.problem("install");
            }
        }
        self.pending = newer(from, &self.to).unwrap_or_default();
        self.source.build = (!self.pending.is_empty()).then(|| build_key(from, &self.pending)).flatten();
        self.build_made = made_of(from, &self.pending);
        self.publish();
        done
    }

    /// Whether the program at `exe` (as /proc shows it) is one of ours
    /// from the install directory, since replaced there.
    pub fn replaced_here(&self, exe: &Path) -> bool {
        replaced(exe, &self.to)
    }

    /// Screens' sessions (headless olo-sessions) still running an
    /// olo-session replaced here: those from before screens followed an
    /// upgrade by themselves (`Session::follow_install`), by pid.
    pub fn old_screens(&self) -> Vec<i32> {
        let uid = unsafe { libc::getuid() };
        let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
        let mut out = Vec::new();
        for e in dir.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
            if std::fs::metadata(e.path()).map(|m| std::os::unix::fs::MetadataExt::uid(&m)).ok() != Some(uid) {
                continue;
            }
            let Ok(exe) = std::fs::read_link(e.path().join("exe")) else { continue };
            if !exe.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("olo-session")) || !self.replaced_here(&exe) {
                continue;
            }
            let Ok(args) = std::fs::read(e.path().join("cmdline")) else { continue };
            if args.split(|&b| b == 0).any(|a| a == b"--headless") {
                out.push(pid);
            }
        }
        out
    }

    /// Tell our programs still running from files just replaced in the
    /// install directory (the kit re-executes them in place, with their
    /// windows). Leaves out `skip` (us and app_server).
    pub fn nudge(&self, skip: &[i32]) {
        // SAFETY: getuid cannot fail.
        let uid = unsafe { libc::getuid() };
        let Ok(dir) = std::fs::read_dir("/proc") else { return };
        for e in dir.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
            if skip.contains(&pid) || std::fs::metadata(e.path()).map(|m| std::os::unix::fs::MetadataExt::uid(&m)).ok() != Some(uid) {
                continue;
            }
            if let Ok(exe) = std::fs::read_link(e.path().join("exe"))
                && replaced(&exe, &self.to)
            {
                crate::log(format!("asking {} (pid {pid}) to upgrade", exe.display()));
                // SAFETY: SIGURG (ignored unless handled) to our own program.
                unsafe { libc::kill(pid, libc::SIGURG) };
            }
        }
    }

    /// The session's programs (by `display` in their environment) still
    /// running a binary of ours that was replaced, by pid and name, but
    /// for `skip`: what an upgrade left behind (`Session::check_stale`).
    pub fn stale(&self, skip: &[i32], display: &str) -> Vec<(i32, String)> {
        let uid = unsafe { libc::getuid() };
        let mut out = Vec::new();
        let Ok(dir) = std::fs::read_dir("/proc") else { return out };
        for e in dir.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
            if skip.contains(&pid) || std::fs::metadata(e.path()).map(|m| std::os::unix::fs::MetadataExt::uid(&m)).ok() != Some(uid) {
                continue;
            }
            let Ok(exe) = std::fs::read_link(e.path().join("exe")) else { continue };
            if !replaced(&exe, &self.to) {
                continue;
            }
            let Ok(env) = std::fs::read(e.path().join("environ")) else { continue };
            let wanted = format!("WAYLAND_DISPLAY={display}");
            if !env.split(|&b| b == 0).any(|v| v == wanted.as_bytes()) {
                continue;
            }
            let name = exe.file_name().and_then(|n| n.to_str()).unwrap_or_default().trim_end_matches(" (deleted)").to_owned();
            out.push((pid, name));
        }
        out.sort();
        out
    }

    pub fn forget(&self) {
        let _ = std::fs::remove_file(self.state.with_extension("source.json"));
        let _ = std::fs::remove_file(&self.state);
    }
}

/// Programs of ours left from a session that has gone (Ben, 2026-11-05:
/// "make the upgrade process identify any zombies that have been leftover
/// from past upgrades and kill them"): the user's processes running one
/// of our programs whose display (`WAYLAND_DISPLAY`, its socket in
/// `runtime`) no longer exists, a session's or a test session's that
/// ended without them. Not one younger than 30 s (a session starting),
/// nor one with no display in its environment (a coding agent's MCP
/// server, a service), nor `skip`. Each with its start time (so it's
/// killed later only if it's still the same process) and why.
pub fn leftovers(runtime: &Path, skip: &[i32]) -> Vec<(i32, u64, String)> {
    leftovers_aged(runtime, skip, 30.0)
}

/// [`leftovers`] at least `min_age` seconds old.
fn leftovers_aged(runtime: &Path, skip: &[i32], min_age: f64) -> Vec<(i32, u64, String)> {
    let uid = unsafe { libc::getuid() };
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else { return out };
    let uptime = std::fs::read_to_string("/proc/uptime").ok().and_then(|u| u.split_whitespace().next()?.parse::<f64>().ok()).unwrap_or(0.0);
    // SAFETY: sysconf can't fail for this.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    for e in dir.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
        if skip.contains(&pid) || std::fs::metadata(e.path()).map(|m| std::os::unix::fs::MetadataExt::uid(&m)).ok() != Some(uid) {
            continue;
        }
        let Ok(exe) = std::fs::read_link(e.path().join("exe")) else { continue };
        let name = exe.file_name().and_then(|n| n.to_str()).unwrap_or_default().trim_end_matches(" (deleted)").to_owned();
        if !(name.starts_with("olo-") || name.starts_with("tabula-")) {
            continue;
        }
        let Some(started) = start_time(pid) else { continue };
        if uptime - started as f64 / hz < min_age {
            continue;
        }
        let Ok(env) = std::fs::read(e.path().join("environ")) else { continue };
        let Some(display) = env.split(|&b| b == 0).find_map(|v| v.strip_prefix(b"WAYLAND_DISPLAY=")).map(|d| String::from_utf8_lossy(d).into_owned()).filter(|d| !d.is_empty()) else { continue };
        let socket = if display.starts_with('/') { PathBuf::from(&display) } else { runtime.join(&display) };
        if socket.exists() {
            continue;
        }
        out.push((pid, started, format!("{name} (pid {pid}): its display {display} has gone")));
    }
    out.sort();
    out
}

/// When process `pid` started (clock ticks after boot), to know it again.
pub fn start_time(pid: i32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()
}

/// The program that started `pid`, if it isn't one of ours: such a
/// process is left alone (the rule, and why, in olo-system, which Olo
/// Doctor goes by too).
pub use olo_system::procs::started_by_another;

/// Was the program at `exe` (as /proc shows it) one of ours in `dir`
/// whose file has since been replaced?
fn replaced(exe: &Path, dir: &Path) -> bool {
    let Some(name) = exe.file_name().and_then(|n| n.to_str()) else { return false };
    let Some(name) = name.strip_suffix(" (deleted)") else { return false };
    // A program from before the rename is still running as `tabula-…`.
    (name.starts_with("olo-") || name.starts_with("tabula-")) && exe.parent().is_some_and(|p| same_dir(p, dir))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Where `dir` has an old program (`tabula-X`) and its new one
/// (`olo-X`), make the old name a link to the new (so whatever runs it by
/// the old name, a login screen's entry or a program re-executing itself,
/// gets the new program). The links replace the files in one step; what
/// was running from them carries on until it re-executes.
pub fn link_old_names(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(old) = olo_xdg::legacy::old_program(&name) else { continue };
        if name.contains('.') || !e.path().is_file() {
            continue;
        }
        let old_path = dir.join(&old);
        let Ok(m) = std::fs::symlink_metadata(&old_path) else { continue };
        if m.file_type().is_symlink() && std::fs::read_link(&old_path).is_ok_and(|t| t == Path::new(&name)) {
            continue;
        }
        let tmp = dir.join(format!(".{old}.link"));
        let _ = std::fs::remove_file(&tmp);
        let made = std::os::unix::fs::symlink(&name, &tmp).and_then(|()| std::fs::rename(&tmp, &old_path));
        match made {
            Ok(()) => crate::log(format!("{old} is now a link to {name}")),
            Err(e) => crate::log(format!("could not link {old} to {name}: {e}")),
        }
    }
}

/// Is cargo building there? (It holds one of its locks while it does:
/// `.cargo-lock`, or in newer cargo `.cargo-build-lock` and
/// `.cargo-artifact-lock`.)
fn building(from: &Path) -> bool {
    [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"].iter().any(|name| {
        let Ok(lock) = std::fs::File::open(from.join(name)) else { return false };
        // SAFETY: flock on a file we own; released at once.
        unsafe {
            if libc::flock(lock.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) != 0 {
                return true;
            }
            libc::flock(lock.as_raw_fd(), libc::LOCK_UN);
        }
        false
    })
}

/// What was heard before this session began, set right for the Olo it
/// runs now: a session that comes back from installing a release still
/// had on file that the release was a newer one, until it asked again
/// two minutes on, and About Olo offered what had just been put in
/// (Ben, 2026-11-26). The release on file that is the one installed in
/// `to`'s prefix is no longer newer.
fn settle_heard(path: &Path, to: &Path) {
    let installed = to.parent().and_then(|prefix| std::fs::read_to_string(prefix.join("share/olo/version")).ok()).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    let heard = std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let (Some(installed), Some(mut heard)) = (installed, heard) else { return };
    if heard["newer"].as_bool() == Some(true) && heard["version"].as_str() == Some(installed.as_str()) {
        heard["newer"] = false.into();
        let tmp = path.with_extension("new");
        if serde_json::to_vec(&heard).is_ok_and(|b| std::fs::write(&tmp, b).is_ok()) {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

/// What was heard, written whole (a reader never sees half of it).
fn write_heard(path: &Path, heard: &Heard) {
    let tmp = path.with_extension("new");
    if serde_json::to_vec(heard).is_ok_and(|b| std::fs::write(&tmp, b).is_ok()) {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// `olo-release` (beside the session in `to`) run with `args` and the
/// install's prefix, at a low priority, what it says read on a thread of
/// its own: each line, as JSON. (The session's `reap` reaps it.) None if
/// it isn't there or can't start.
fn run_release(to: &Path, args: &[&str]) -> Option<mpsc::Receiver<serde_json::Value>> {
    let program = to.join("olo-release");
    if !program.is_file() {
        return None;
    }
    let mut cmd = std::process::Command::new(&program);
    cmd.args(args).arg("--prefix").arg(to.parent()?).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped());
    // SAFETY: async-signal-safe calls only, between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            // No signals blocked (the session blocks its own), and in
            // the background: a download and an unpack, never ahead of
            // what the person is doing.
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
            libc::setpriority(libc::PRIO_PROCESS, 0, 10);
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| crate::log(format!("couldn't start olo-release: {e}"))).ok()?;
    let out = child.stdout.take()?;
    // (Reaped by the session's waitpid, not through `Child`.)
    std::mem::forget(child);
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("olo-release".into())
        .spawn(move || {
            for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line)
                    && tx.send(v).is_err()
                {
                    break;
                }
            }
        })
        .ok()?;
    Some(rx)
}

/// When the newest of `programs` in `from` was made (seconds since the
/// epoch).
fn made_of(from: &Path, programs: &[String]) -> Option<u64> {
    programs.iter().filter_map(|p| std::fs::metadata(from.join(p)).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())).max()
}

/// Our programs in `from` that are newer than (or missing from) `to`;
/// None while one is too fresh to trust.
fn newer(from: &Path, to: &Path) -> Option<Vec<String>> {
    candidates(from, to, false)
}

fn build_key(from: &Path, programs: &[String]) -> Option<String> {
    use std::{
        hash::{DefaultHasher, Hash, Hasher},
        os::unix::fs::MetadataExt,
    };
    let mut h = DefaultHasher::new();
    for name in programs {
        let meta = from.join(name).symlink_metadata().ok()?;
        (name, meta.dev(), meta.ino(), meta.size(), meta.ctime(), meta.ctime_nsec()).hash(&mut h);
    }
    Some(format!("{:016x}", h.finish()))
}

fn candidates(from: &Path, to: &Path, switching: bool) -> Option<Vec<String>> {
    let now = SystemTime::now();
    let mut out = Vec::new();
    for e in std::fs::read_dir(from).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("olo-") || name.contains('.') || RETIRED.contains(&name.as_str()) {
            continue;
        }
        let Ok(m) = e.metadata() else { continue };
        if !m.is_file() || m.permissions().mode() & 0o111 == 0 {
            continue;
        }
        let Ok(built) = m.modified() else { continue };
        if now.duration_since(built).unwrap_or_default() < SETTLE {
            return None;
        }
        let installed = std::fs::metadata(to.join(&name)).and_then(|m| m.modified()).ok();
        if switching || installed.is_none_or(|i| built > i) {
            out.push(name);
        }
    }
    out.sort();
    Some(out)
}

/// Copy the build tree's icons (`data/icons/svg`: the drawings, found
/// above `from`, the build's output directory) into `to` where they're
/// new or newer, and take away what an older Olo kept there (its icons
/// as pictures at each size, and their list); how many changed.
fn sync_icons(from: &Path, to: &Path) -> std::io::Result<usize> {
    let Some(src) = from.ancestors().skip(1).take(4).map(|d| d.join("data/icons")).find(|d| d.join("svg").is_dir()) else {
        return Ok(0);
    };
    std::fs::create_dir_all(to)?;
    Ok(sync_drawings(&src, to)? + drop_pictures(to)?)
}

/// Whether `a` was changed after `b`, or `b` is missing.
fn is_newer(a: &Path, b: &Path) -> bool {
    let m = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    m(b).is_none_or(|b| m(a).is_some_and(|a| a > b))
}

/// Copy an icon set's drawings (`src/svg/*.svg`) and, a theme's, its
/// rules for the classic set's (`src/recolour.txt`) into `to` where new
/// or newer, and take away the drawings and rules it no longer has; how
/// many changed. (Not its sources or anything else beside them.)
fn sync_drawings(src: &Path, to: &Path) -> std::io::Result<usize> {
    let mut n = 0;
    let (drawings, dest) = (src.join("svg"), to.join("svg"));
    if drawings.is_dir() {
        std::fs::create_dir_all(&dest)?;
        for e in std::fs::read_dir(&drawings)?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".svg") && is_newer(&e.path(), &dest.join(&name)) {
                install(&e.path(), &dest, &name)?;
                std::fs::set_permissions(dest.join(&name), std::fs::Permissions::from_mode(0o644))?;
                n += 1;
            }
        }
    }
    for e in std::fs::read_dir(&dest).into_iter().flatten().flatten() {
        if !drawings.join(e.file_name()).is_file() {
            std::fs::remove_file(e.path())?;
            n += 1;
        }
    }
    let rules = src.join("recolour.txt");
    if rules.is_file() {
        if is_newer(&rules, &to.join("recolour.txt")) {
            std::fs::create_dir_all(to)?;
            install(&rules, to, "recolour.txt")?;
            std::fs::set_permissions(to.join("recolour.txt"), std::fs::Permissions::from_mode(0o644))?;
            n += 1;
        }
    } else if to.join("recolour.txt").exists() {
        std::fs::remove_file(to.join("recolour.txt"))?;
        n += 1;
    }
    Ok(n)
}

/// Take away an icon set's pictures at each size (`16/`, `24/`, …) and
/// their list, from when icons were pictures: nothing reads them, and
/// they were most of what an install held; how many folders and files
/// went.
fn drop_pictures(set: &Path) -> std::io::Result<usize> {
    let mut n = 0;
    for e in std::fs::read_dir(set).into_iter().flatten().flatten() {
        if e.file_name().to_str().is_some_and(|name| name.parse::<u32>().is_ok()) && e.path().is_dir() {
            std::fs::remove_dir_all(e.path())?;
            n += 1;
        }
    }
    if set.join("manifest.txt").is_file() {
        std::fs::remove_file(set.join("manifest.txt"))?;
        n += 1;
    }
    Ok(n)
}

/// Copy the PNGs in `src` into `to` where new or newer, each put in place
/// whole (a clone where the file system can); how many.
fn sync_pngs(src: &Path, to: &Path) -> std::io::Result<usize> {
    let mut n = 0;
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(src)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.ends_with(".png") && is_newer(&e.path(), &to.join(&name)) {
            install(&e.path(), to, &name)?;
            std::fs::set_permissions(to.join(&name), std::fs::Permissions::from_mode(0o644))?;
            n += 1;
        }
    }
    Ok(n)
}

/// Copy the build tree's brand pictures (`data/brand`: the wordmark, and
/// in `sizes/` the logo pre-scaled for the veil and the boot splash) into
/// `to` where new or newer; how many.
fn sync_brand(from: &Path, to: &Path) -> std::io::Result<usize> {
    let Some(src) = from.ancestors().skip(1).take(4).map(|d| d.join("data/brand")).find(|d| d.is_dir()) else {
        return Ok(0);
    };
    let sizes = if src.join("sizes").is_dir() { sync_pngs(&src.join("sizes"), &to.join("sizes"))? } else { 0 };
    Ok(sync_pngs(&src, to)? + sizes)
}

/// Copy the text files of the build tree's `data/FOLDER` into `to` where
/// new or newer; how many: the catalogs (`words`: Olo's word list and
/// each language's words, which every program reads at its start:
/// `olo_kit_base::words`) and the accents (`accents`: each language's,
/// which app_server reads for the keyboard's layout). Each written beside
/// and moved into place, so a program starting meanwhile reads a whole
/// one.
fn sync_texts(from: &Path, folder: &str, to: &Path) -> std::io::Result<usize> {
    let Some(src) = from.ancestors().skip(1).take(4).map(|d| d.join("data").join(folder)).find(|d| d.is_dir()) else {
        return Ok(0);
    };
    let mut n = 0;
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(&src)?.flatten() {
        let (path, dest) = (e.path(), to.join(e.file_name()));
        if path.extension().is_some_and(|x| x == "txt") && is_newer(&path, &dest) {
            let new = dest.with_extension("txt.new");
            std::fs::copy(&path, &new)?;
            std::fs::rename(&new, &dest)?;
            n += 1;
        }
    }
    Ok(n)
}

/// Copy the build tree's models that read the text in pictures
/// (`data/ocr`: the two models, their licence and what they are) into
/// `to` where new or newer; how many files.
fn sync_ocr(from: &Path, to: &Path) -> std::io::Result<usize> {
    let Some(src) = from.ancestors().skip(1).take(4).map(|d| d.join("data/ocr")).find(|d| d.is_dir()) else {
        return Ok(0);
    };
    let mut n = 0;
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(&src)?.flatten() {
        let (path, dest) = (e.path(), to.join(e.file_name()));
        if path.is_file() && is_newer(&path, &dest) {
            std::fs::copy(&path, &dest)?;
            n += 1;
        }
    }
    Ok(n)
}

/// Copy the build tree's fonts (`data/fonts`: the faces and their
/// licence) into `to` where new or newer; how many files.
fn sync_fonts(from: &Path, to: &Path) -> std::io::Result<usize> {
    let Some(src) = from.ancestors().skip(1).take(4).map(|d| d.join("data/fonts")).find(|d| d.is_dir()) else {
        return Ok(0);
    };
    let mut n = 0;
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(&src)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if [".ttf", ".otf", ".txt", ".md"].iter().any(|x| name.ends_with(x)) && is_newer(&e.path(), &to.join(&name)) {
            install(&e.path(), to, &name)?;
            std::fs::set_permissions(to.join(&name), std::fs::Permissions::from_mode(0o644))?;
            n += 1;
        }
    }
    Ok(n)
}

/// Copy the build tree's themes (`data/themes/<id>`: each one's own
/// drawings and its colours for the classic set's, `sync_drawings`) into
/// `to` where new or newer, and take
/// away the ones it no longer has (the themes there were before Classic
/// and Platinum) and a theme's own wordmark (`brand/`: the wordmark is the
/// brand's since November 2026, the same in every theme); how many
/// changed.
fn sync_themes(from: &Path, to: &Path) -> std::io::Result<usize> {
    let Some(src) = from.ancestors().skip(1).take(4).map(|d| d.join("data/themes")).find(|d| d.is_dir()) else {
        return Ok(0);
    };
    let mut n = 0;
    for e in std::fs::read_dir(&src)?.flatten() {
        let (theme, dest) = (e.path(), to.join(e.file_name()));
        if theme.join("icons").is_dir() {
            n += sync_drawings(&theme.join("icons"), &dest.join("icons"))? + drop_pictures(&dest.join("icons"))?;
        }
        if dest.join("brand").is_dir() {
            std::fs::remove_dir_all(dest.join("brand"))?;
            n += 1;
        }
    }
    for e in std::fs::read_dir(to).into_iter().flatten().flatten() {
        if e.path().is_dir() && !src.join(e.file_name()).is_dir() {
            std::fs::remove_dir_all(e.path())?;
            n += 1;
        }
    }
    Ok(n)
}

/// [`sync_data`] by the version just installed, once running, where what
/// was installed is the build tree's: `running` (the program running,
/// from the install beside `to`) holds what the tree's of that name holds.
/// Where a release was installed instead (`olo-release`, which puts the
/// release's own data in place), the tree's is left alone: a tree left on
/// an older commit took back what the release had brought, its drawings
/// copied over the release's and the drawings it lacked taken away (Ben,
/// 2026-12-05: Olo Agent Armada's icon was the generic one in Deskbar
/// after v2026.12.05.4; its drawing was gone from the installed icons, and
/// the one it was renamed from was back, from a tree built before the
/// rename).
pub fn sync_data_after_install(from: &Path, to: &Path, running: &Path) {
    let built_here = running.file_name().is_some_and(|name| same_bytes(&from.join(name), running));
    if built_here {
        sync_data(from, to);
    } else {
        crate::log(format!("installed from a release: its data kept, not {}'s", from.display()));
    }
}

/// Whether the files at `a` and `b` hold the same bytes.
fn same_bytes(a: &Path, b: &Path) -> bool {
    use std::io::Read as _;
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else { return false };
    if ma.len() != mb.len() {
        return false;
    }
    let (Ok(fa), Ok(fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    let (mut fa, mut fb) = (std::io::BufReader::with_capacity(1 << 20, fa), std::io::BufReader::with_capacity(1 << 20, fb));
    let (mut ba, mut bb) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let Ok(n) = fa.read(&mut ba) else { return false };
        if n == 0 {
            return true;
        }
        if fb.read_exact(&mut bb[..n]).is_err() || ba[..n] != bb[..n] {
            return false;
        }
    }
}

/// What comes with the programs (icons, the brand's pictures, fonts,
/// themes, the wallpaper pack), copied from the build tree `from` to the
/// install beside `to` where new or newer. An upgrade does it as it
/// installs, and the version it installed does it again once running
/// (`Session::resume`, [`sync_data_after_install`]): what an older version
/// didn't know to copy (the pack's JPEG pictures and tiles, 2026-11-15)
/// comes then, not at the upgrade after.
pub fn sync_data(from: &Path, to: &Path) {
    sync_all_data(from, to);
}

fn sync_all_data(from: &Path, to: &Path) -> bool {
    let Some(prefix) = to.parent() else { return false };
    let mut ok = true;
    match sync_icons(from, &prefix.join("share/olo/icons")) {
        Ok(0) => {}
        Ok(n) => crate::log(format!("installed {n} new or changed icons")),
        Err(e) => {
            ok = false;
            crate::log(format!("could not install icons: {e}"));
        }
    }
    // (Before the programs start again in them.)
    match sync_texts(from, "words", &prefix.join("share/olo/words")) {
        Ok(0) => {}
        Ok(n) => crate::log(format!("installed {n} new or changed catalogs of words")),
        Err(e) => {
            ok = false;
            crate::log(format!("could not install the catalogs of words: {e}"));
        }
    }
    match sync_texts(from, "accents", &prefix.join("share/olo/accents")) {
        Ok(0) => {}
        Ok(n) => crate::log(format!("installed {n} new or changed lists of accents")),
        Err(e) => crate::log(format!("could not install the lists of accents: {e}")),
    }
    match sync_brand(from, &prefix.join("share/olo/brand")) {
        Ok(0) => {}
        Ok(n) => crate::log(format!("installed {n} new or changed brand pictures")),
        Err(e) => {
            ok = false;
            crate::log(format!("could not install the brand pictures: {e}"));
        }
    }
    match sync_fonts(from, &prefix.join("share/olo/fonts")) {
        Ok(0) => {}
        Ok(n) => crate::log(format!("installed {n} new or changed fonts")),
        Err(e) => {
            ok = false;
            crate::log(format!("could not install the fonts: {e}"));
        }
    }
    match sync_ocr(from, &prefix.join("share/olo/ocr")) {
        Ok(0) => {}
        Ok(n) => crate::log(format!("installed {n} new or changed files of the models that read text in pictures")),
        Err(e) => {
            ok = false;
            crate::log(format!("could not install the models that read text in pictures: {e}"));
        }
    }
    match sync_themes(from, &prefix.join("share/olo/themes")) {
        Ok(0) => {}
        Ok(n) => crate::log(format!("installed {n} new or changed theme pictures")),
        Err(e) => {
            ok = false;
            crate::log(format!("could not install the themes: {e}"));
        }
    }
    match sync_wallpapers(from, &prefix.join("share/olo/wallpapers")) {
        Ok(0) => {}
        Ok(n) => crate::log(format!("installed {n} new or changed wallpapers")),
        Err(e) => {
            ok = false;
            crate::log(format!("could not install wallpapers: {e}"));
        }
    }
    match sync_pam_module(from, &prefix.join("lib/olo")) {
        Ok(false) => {}
        Ok(true) => crate::log("installed a new pam_olo_keyring.so (Olo Doctor puts it in the login screen's place)"),
        Err(e) => {
            ok = false;
            crate::log(format!("could not install pam_olo_keyring.so: {e}"));
        }
    }
    ok
}

/// The PAM module that opens Olo's keyring with the login password
/// (`libpam_olo_keyring.so`, built beside the programs) copied into `to`
/// as `pam_olo_keyring.so` where new or newer: not a program, so not in
/// `bin`. Only root can put it where PAM loads it (Olo Doctor's login
/// screen fix does, from here); before, a person's install never had
/// it, so their typed password opened nothing (2026-11-15). Whether it
/// was copied.
fn sync_pam_module(from: &Path, to: &Path) -> std::io::Result<bool> {
    let built = from.join("libpam_olo_keyring.so");
    if !built.is_file() || !is_newer(&built, &to.join("pam_olo_keyring.so")) {
        return Ok(false);
    }
    std::fs::create_dir_all(to)?;
    install(&built, to, "pam_olo_keyring.so")?;
    std::fs::set_permissions(to.join("pam_olo_keyring.so"), std::fs::Permissions::from_mode(0o755))?;
    Ok(true)
}

/// Copy the build tree's wallpaper pack (`data/wallpapers`: the manifest,
/// both shapes and the previews) into `to` where new or newer, by clone
/// where the file system can (the pack is 1.6 GB, lossless), and take away the
/// pictures it no longer has; how many files changed.
fn sync_wallpapers(from: &Path, to: &Path) -> std::io::Result<usize> {
    let Some(src) = from.ancestors().skip(1).take(4).map(|d| d.join("data/wallpapers")).find(|d| d.join("pack.txt").is_file()) else {
        return Ok(0);
    };
    let mut n = 0;
    for sub in ["", "4k", "ultrawide", "thumbs", "tiles"] {
        let (from_dir, to_dir) = (src.join(sub), to.join(sub));
        let Ok(entries) = std::fs::read_dir(&from_dir) else { continue };
        std::fs::create_dir_all(&to_dir)?;
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            // (The pictures in any of the pack's formats, their gain maps and previews.)
            let wanted = olo_xdg::wallpapers::is_picture(&name) || name.ends_with(".png") || name == "pack.txt";
            if e.path().is_file() && wanted && is_newer(&e.path(), &to_dir.join(&name)) {
                install(&e.path(), &to_dir, &name)?;
                std::fs::set_permissions(to_dir.join(&name), std::fs::Permissions::from_mode(0o644))?;
                n += 1;
            }
        }
        for e in std::fs::read_dir(&to_dir)?.flatten() {
            let name = e.file_name();
            // (A picture converted to WebP leaves its PNG or JPEG here: gone.)
            let picture = olo_xdg::wallpapers::is_picture(&name.to_string_lossy()) || name.to_string_lossy().ends_with(".png");
            if e.path().is_file() && picture && !from_dir.join(&name).is_file() {
                std::fs::remove_file(e.path())?;
                n += 1;
            }
        }
    }
    Ok(n)
}

/// Older readers prefer the version file. Retire it before publishing
/// the folder receipt so the two cannot disagree after an interruption.
fn record_build(share: &Path, from: &Path) -> std::io::Result<()> {
    for name in ["release.sha256", "version"] {
        if let Err(e) = std::fs::remove_file(share.join(name))
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e);
        }
    }
    let record = serde_json::json!({"recorded": true, "folder": from});
    updates::write_atomic(&share.join("release.json"), record.to_string().as_bytes())
}

/// Put `src` in `dir` as `name`: a clone of the file where the file system
/// can (btrfs, XFS: instant, no space), else a copy, under a temporary
/// name renamed into place, so running programs keep their old file.
fn install(src: &Path, dir: &Path, name: &str) -> std::io::Result<()> {
    let tmp = dir.join(format!(".{name}.new"));
    let _ = std::fs::remove_file(&tmp);
    let from = std::fs::File::open(src)?;
    let to = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    // SAFETY: FICLONE between two files we hold open.
    let cloned = unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE, from.as_raw_fd()) } == 0;
    drop(to);
    if !cloned {
        std::fs::copy(src, &tmp)?;
    }
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    std::fs::rename(&tmp, dir.join(name)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spawn_just_copied;

    fn install_stand_in(program: &Path, script: &str) {
        std::fs::write(program, script).unwrap();
        std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A concurrent fork may still hold the script open for writing.
        // Both stubs ignore probe. Keep the watcher's real launch unchanged.
        let mut probe = spawn_just_copied(std::process::Command::new(program).arg("probe"));
        assert!(probe.wait().unwrap().success());
    }

    /// The person's session's watcher and `olo-release` (a stand-in,
    /// saying what the real one says): a newer release asked for and
    /// offered in Deskbar's file, then, chosen, installed, how far said
    /// as it goes, and what it put in place handed to the session.
    #[test]
    fn a_release_offered_then_installed() {
        let scratch = crate::test_dir::new("olo-release-watch-");
        let dir = scratch.path();
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(dir.join("share/olo")).unwrap();
        let stand_in = bin.join("olo-release");
        install_stand_in(
            &stand_in,
            "#!/bin/sh\ncase \"$1\" in\nlatest) echo '{\"version\":\"2\",\"title\":\"Olo 2\",\"made\":123,\"newer\":true,\"download_bytes\":10}' ;;\ninstall) echo '{\"doing\":\"downloading\",\"fraction\":0.5}'; echo '{\"installed\":[\"olo-a\"],\"version\":\"2\"}' ;;\nesac\n",
        );
        // A copy of the session's install with no build tree here.
        std::fs::write(dir.join("share/olo/version"), "1").unwrap();
        let mut w = Watcher::with_paths(&bin, true, || (dir.join("state.json"), dir.join("heard.json"), dir.join("updates.json"))).expect("an install to watch for releases");
        assert!(w.from.is_none());
        w.releases.as_mut().unwrap().next = Instant::now();
        let until = Instant::now() + Duration::from_secs(10);
        let state = w.state.clone();
        let read = || -> serde_json::Value { std::fs::read(&state).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default() };
        while read()["release"]["version"] != "2" {
            assert!(Instant::now() < until, "never offered");
            w.check();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(read()["release"]["title"], "Olo 2");
        // Chosen: installed, and handed over.
        assert!(w.install(Some(Choice::Release)).is_empty(), "a release's install goes on in the background");
        assert_eq!(read()["installing"]["version"], "2");
        let done = loop {
            assert!(Instant::now() < until, "never installed");
            w.check();
            if let Some(done) = w.release_installed() {
                break done;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(done, ["olo-a"]);
        assert!(!state.exists(), "nothing on offer any more");
    }

    /// Which upgrade: as said in its file, read once.
    #[test]
    fn the_choice_is_read_once() {
        let scratch = crate::test_dir::new("olo-choice-");
        let path = scratch.path().join("choice");
        std::fs::write(&path, "release\n").unwrap();
        assert_eq!(take_choice(&path), Some(Choice::Release));
        for c in [Choice::Check, Choice::Tag("v2026.11.24.2".into()), Choice::Build] {
            std::fs::write(&path, c.said()).unwrap();
            assert_eq!(take_choice(&path), Some(c));
        }
        // (A tag that isn't one is no choice: it would be passed on.)
        std::fs::write(&path, "release:v1; rm -rf ~").unwrap();
        assert_eq!(take_choice(&path), None);
        assert_eq!(take_choice(&path), None);
        std::fs::write(&path, "nonsense").unwrap();
        assert_eq!(take_choice(&path), None);
        assert!(!path.exists());
    }

    #[test]
    fn a_program_whose_display_has_gone_is_left_over() {
        // One of ours (by name) three times: its display gone, there, none.
        let scratch = crate::test_dir::new("olo-leftovers-");
        let dir = scratch.path();
        let ours = dir.join("olo-test-sleep");
        std::fs::copy("/usr/bin/sleep", &ours).unwrap();
        std::fs::write(dir.join("wayland-here"), b"").unwrap();
        let run = |display: Option<&str>| {
            let mut c = std::process::Command::new(&ours);
            c.arg("5").env_remove("WAYLAND_DISPLAY");
            if let Some(d) = display {
                c.env("WAYLAND_DISPLAY", d);
            }
            spawn_just_copied(&mut c)
        };
        let mut gone = run(Some("wayland-gone"));
        let mut here = run(Some("wayland-here"));
        let mut none = run(None);
        std::thread::sleep(std::time::Duration::from_millis(100));
        let found: Vec<i32> = leftovers_aged(dir, &[], 0.0).into_iter().map(|l| l.0).collect();
        // Too young for the real thing (a session starting).
        let young: Vec<i32> = leftovers(dir, &[]).into_iter().map(|l| l.0).collect();
        for c in [&mut gone, &mut here, &mut none] {
            let _ = c.kill();
            let _ = c.wait();
        }
        assert!(found.contains(&(gone.id() as i32)), "{found:?}");
        assert!(!found.contains(&(here.id() as i32)) && !found.contains(&(none.id() as i32)), "{found:?}");
        assert!(!young.contains(&(gone.id() as i32)));
    }

    #[test]
    fn a_screen_on_a_replaced_session_is_old() {
        // Sessions (bash under its name, to have a process to look at):
        // a screen's and a real one's, then the installed program replaced.
        let scratch = crate::test_dir::new("olo-old-screens-");
        let dir = scratch.path();
        let session = dir.join("olo-session");
        std::fs::copy("/usr/bin/bash", &session).unwrap();
        // The executable can already be visible in /proc while its command
        // line is still empty. Both sessions must have started before the
        // upgrade. Let each one say so, then block in Bash until we close
        // its input. A separate sleep would outlive the test.
        let run = |backend: &str| {
            use std::io::Read as _;
            use std::os::{fd::OwnedFd, unix::net::UnixStream};
            use std::process::{Command, Stdio};
            let (mut ready, signal) = UnixStream::pair().unwrap();
            ready.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut child = {
                let mut command = Command::new(&session);
                command.env_clear().args(["--norc", "-c", "printf R; read -r || :", backend]);
                command.stdin(Stdio::piped()).stdout(OwnedFd::from(signal));
                spawn_just_copied(&mut command)
            };
            let mut byte = [0];
            if let Err(error) = ready.read_exact(&mut byte) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("waiting for the {backend} session to start: {error}");
            }
            assert_eq!(byte, *b"R");
            child
        };
        let (mut screen, mut real) = (run("--headless"), run("--tty-udev"));
        let w = Watcher {
            from: Some(dir.join("build")),
            to: dir.to_owned(),
            state: dir.join("state.json"),
            pending: Vec::new(),
            build_made: None,
            last: None,
            wanted: false,
            releases: None,
            heard: PathBuf::from("/nonexistent/heard.json"),
            settings: PathBuf::from("/nonexistent/updates.json"),
            real: false,
            source: SourceState::default(),
            testing: None,
        };
        // Not replaced yet: nothing old.
        assert!(!w.old_screens().contains(&(screen.id() as i32)));
        std::fs::copy("/usr/bin/bash", dir.join(".new")).unwrap();
        std::fs::rename(dir.join(".new"), &session).unwrap();
        let old = w.old_screens();
        for c in [&mut screen, &mut real] {
            // wait closes the pipe and reaps this stand-in.
            assert!(c.wait().unwrap().success());
        }
        assert!(old.contains(&(screen.id() as i32)), "{old:?}");
        assert!(!old.contains(&(real.id() as i32)), "{old:?}");
    }

    #[test]
    fn a_program_another_started_is_known_so() {
        // This test (not one of ours) starting a program: it says who.
        let mut child = std::process::Command::new("sleep").arg("5").spawn().unwrap();
        let by = started_by_another(child.id() as i32);
        let _ = child.kill();
        let _ = child.wait();
        let own = std::fs::read_to_string("/proc/self/comm").unwrap().trim().to_owned();
        assert_eq!(by.as_deref(), Some(own.as_str()));
        // Gone: nothing to say.
        assert_eq!(started_by_another(i32::MAX), None);
    }

    fn program(dir: &Path, name: &str, age: u64) {
        let p = dir.join(name);
        std::fs::write(&p, name).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        let t = SystemTime::now() - Duration::from_secs(age);
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
    }

    /// A program Olo no longer has is never installed from the build
    /// tree (its last build still there), and an upgrade takes it away.
    #[test]
    fn a_retired_program_is_taken_away() {
        let scratch = crate::test_dir::new("olo-retired-");
        let base = scratch.path();
        let (from, to) = (base.join("build"), base.join("bin"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        program(&from, "olo-deskbar", 60);
        program(&from, RETIRED[0], 60);
        program(&to, RETIRED[0], 600);
        assert_eq!(newer(&from, &to).unwrap(), ["olo-deskbar"]);
        let mut w = Watcher {
            from: Some(from),
            to: to.clone(),
            state: base.join("olo-upgrade-test.json"),
            pending: Vec::new(),
            build_made: None,
            last: None,
            wanted: false,
            releases: None,
            heard: PathBuf::from("/nonexistent/heard.json"),
            settings: PathBuf::from("/nonexistent/updates.json"),
            real: false,
            source: SourceState::default(),
            testing: None,
        };
        assert_eq!(w.install(None), ["olo-deskbar"]);
        assert!(to.join("olo-deskbar").exists() && !to.join(RETIRED[0]).exists());
    }

    #[test]
    fn an_upgrade_asked_for_during_a_build_waits_for_it() {
        let base = std::env::temp_dir().join(format!("olo-waiting-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (from, to) = (base.join("build"), base.join("bin"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        program(&from, "olo-deskbar", 60);
        let state = base.join("olo-upgrade-test.json");
        let mut w = Watcher {
            from: Some(from.clone()),
            to,
            state: state.clone(),
            pending: Vec::new(),
            build_made: None,
            last: None,
            wanted: false,
            releases: None,
            heard: PathBuf::from("/nonexistent/heard.json"),
            settings: PathBuf::from("/nonexistent/updates.json"),
            real: false,
            source: SourceState::default(),
            testing: None,
        };
        // Cargo holds its lock while it builds.
        let lock = std::fs::File::create(from.join(".cargo-lock")).unwrap();
        // SAFETY: flock on a file we own.
        assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
        assert!(w.install(None).is_empty());
        let said: Available = serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
        assert!(said.waiting);
        assert!(!w.check());
        // The build done: once. (Another test forking just then holds the
        // lock with it until its child starts: a moment.)
        drop(lock);
        let mut done = false;
        for _ in 0..50 {
            w.last = None;
            if w.check() {
                done = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(done);
        w.last = None;
        assert!(!w.check());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn fonts_come_along() {
        let base = std::env::temp_dir().join(format!("olo-fonts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let build = base.join("repo/target/release");
        std::fs::create_dir_all(&build).unwrap();
        std::fs::create_dir_all(base.join("repo/data/fonts")).unwrap();
        for name in ["NotoSans[wght].ttf", "OFL.txt", ".DS_Store"] {
            std::fs::write(base.join("repo/data/fonts").join(name), name).unwrap();
        }
        let to = base.join("prefix/share/olo/fonts");
        assert_eq!(sync_fonts(&build, &to).unwrap(), 2);
        assert!(to.join("NotoSans[wght].ttf").is_file() && to.join("OFL.txt").is_file() && !to.join(".DS_Store").exists());
        assert_eq!(std::fs::metadata(to.join("OFL.txt")).unwrap().permissions().mode() & 0o777, 0o644);
        // Nothing new: nothing copied.
        assert_eq!(sync_fonts(&build, &to).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn words_come_along() {
        let scratch = crate::test_dir::new("olo-words-");
        let base = scratch.path();
        let build = base.join("repo/target/release");
        std::fs::create_dir_all(&build).unwrap();
        let share = base.join("prefix/share/olo");
        // An older installation has catalogs but no accent lists.
        std::fs::create_dir_all(share.join("words")).unwrap();
        for folder in ["words", "accents"] {
            let data = base.join("repo/data").join(folder);
            std::fs::create_dir_all(&data).unwrap();
            for name in ["en.txt", "de.txt", "notes.md"] {
                std::fs::write(data.join(name), folder).unwrap();
            }
            let to = share.join(folder);
            assert_eq!(sync_texts(&build, folder, &to).unwrap(), 2);
            for name in ["en.txt", "de.txt"] {
                assert_eq!(std::fs::read_to_string(to.join(name)).unwrap(), folder);
            }
            assert!(!to.join("notes.md").exists() && !to.join("de.txt.new").exists());
            assert_eq!(sync_texts(&build, folder, &to).unwrap(), 0);
        }
    }

    #[test]
    fn icons_come_along() {
        let base = std::env::temp_dir().join(format!("olo-icons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let build = base.join("repo/target/release");
        std::fs::create_dir_all(&build).unwrap();
        std::fs::create_dir_all(base.join("repo/data/icons/svg")).unwrap();
        std::fs::create_dir_all(base.join("repo/data/icons/src")).unwrap();
        std::fs::write(base.join("repo/data/icons/svg/lock.svg"), "<svg/>").unwrap();
        std::fs::write(base.join("repo/data/icons/src/lock.png"), "raw").unwrap();
        // What an older Olo installed: pictures at each size, their list,
        // and a drawing there no longer is.
        let to = base.join("prefix/share/olo/icons");
        std::fs::create_dir_all(to.join("16")).unwrap();
        std::fs::create_dir_all(to.join("svg")).unwrap();
        std::fs::write(to.join("16/lock.png"), "png").unwrap();
        std::fs::write(to.join("manifest.txt"), "lock|a padlock\n").unwrap();
        std::fs::write(to.join("svg/gone.svg"), "<svg/>").unwrap();
        assert_eq!(sync_icons(&build, &to).unwrap(), 4);
        assert_eq!(std::fs::read_to_string(to.join("svg/lock.svg")).unwrap(), "<svg/>");
        assert!(!to.join("src").exists() && !to.join("16").exists() && !to.join("manifest.txt").exists() && !to.join("svg/gone.svg").exists());
        // Nothing new: nothing copied.
        assert_eq!(sync_icons(&build, &to).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The version just installed copies the build tree's data again only
    /// where it is that tree's build: after a release's install, a tree on
    /// an older commit takes nothing back (it took the release's new
    /// drawings away, Olo Agent Armada's among them, and put back the one it
    /// was renamed from).
    #[test]
    fn a_releases_data_is_kept_from_an_older_tree() {
        let scratch = crate::test_dir::new("olo-after-install-");
        let base = scratch.path();
        let (tree, bin) = (base.join("repo/target/release"), base.join("prefix/bin"));
        let icons = base.join("prefix/share/olo/icons/svg");
        for dir in [&tree, &bin, &icons, &base.join("repo/data/icons/svg")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(tree.join("olo-session"), "built from the tree").unwrap();
        std::fs::write(base.join("repo/data/icons/svg/agent-factory.svg"), "<svg/>").unwrap();
        // The release's program and its drawing.
        std::fs::write(bin.join("olo-session"), "the release's build").unwrap();
        std::fs::write(icons.join("agent-armada.svg"), "<svg/>").unwrap();
        sync_data_after_install(&tree, &bin, &bin.join("olo-session"));
        assert!(icons.join("agent-armada.svg").is_file(), "the release's drawing was taken away");
        assert!(!icons.join("agent-factory.svg").exists(), "the tree's old drawing came back");
        // The tree's own build installed: its data is what comes with it.
        std::fs::write(bin.join("olo-session"), "built from the tree").unwrap();
        sync_data_after_install(&tree, &bin, &bin.join("olo-session"));
        assert!(icons.join("agent-factory.svg").is_file() && !icons.join("agent-armada.svg").exists());
    }

    #[test]
    fn themes_come_along() {
        let base = std::env::temp_dir().join(format!("olo-themes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let build = base.join("repo/target/release");
        let theme = base.join("repo/data/themes/platinum");
        std::fs::create_dir_all(&build).unwrap();
        for dir in ["icons/svg", "src"] {
            std::fs::create_dir_all(theme.join(dir)).unwrap();
        }
        std::fs::write(theme.join("icons/svg/lock.svg"), "<svg/>").unwrap();
        std::fs::write(theme.join("icons/recolour.txt"), "ink 000000\n").unwrap();
        std::fs::write(theme.join("src/lock.png"), "raw").unwrap();
        let to = base.join("prefix/share/olo/themes");
        // A theme there was once, installed before.
        std::fs::create_dir_all(to.join("soft-be/icons/16")).unwrap();
        std::fs::write(to.join("soft-be/icons/16/lock.png"), "png").unwrap();
        // The theme's own wordmark, from before the brand's was everyone's,
        // and its icons as pictures.
        std::fs::create_dir_all(to.join("platinum/brand")).unwrap();
        std::fs::write(to.join("platinum/brand/olo-wordmark.png"), "png").unwrap();
        std::fs::create_dir_all(to.join("platinum/icons/16")).unwrap();
        std::fs::write(to.join("platinum/icons/16/lock.png"), "png").unwrap();
        assert_eq!(sync_themes(&build, &to).unwrap(), 5);
        let ours = to.join("platinum");
        assert!(ours.join("icons/svg/lock.svg").is_file() && !ours.join("brand").exists() && !ours.join("icons/16").exists());
        assert_eq!(std::fs::read_to_string(ours.join("icons/recolour.txt")).unwrap(), "ink 000000\n");
        assert!(!ours.join("src").exists());
        assert!(!to.join("soft-be").exists(), "a theme that went stayed");
        assert_eq!(sync_themes(&build, &to).unwrap(), 0);
        // The theme's rules gone from the tree: gone from the install.
        std::fs::remove_file(theme.join("icons/recolour.txt")).unwrap();
        assert_eq!(sync_themes(&build, &to).unwrap(), 1);
        assert!(!ours.join("icons/recolour.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn wallpapers_come_along_and_old_ones_go() {
        let base = std::env::temp_dir().join(format!("olo-wallpapers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let build = base.join("repo/target/release");
        let pack = base.join("repo/data/wallpapers");
        std::fs::create_dir_all(&build).unwrap();
        std::fs::create_dir_all(pack.join("4k")).unwrap();
        std::fs::write(pack.join("pack.txt"), "classic|Classic\n").unwrap();
        std::fs::write(pack.join("4k/classic.png"), "png").unwrap();
        // The retro collections' pictures are JPEGs, their patterns tiles.
        std::fs::write(pack.join("4k/blueberry-union.jpg"), "jpg").unwrap();
        std::fs::create_dir_all(pack.join("tiles")).unwrap();
        std::fs::write(pack.join("tiles/weave.png"), "png").unwrap();
        let to = base.join("prefix/share/olo/wallpapers");
        std::fs::create_dir_all(to.join("4k")).unwrap();
        std::fs::write(to.join("4k/bebox.png"), "png").unwrap();
        assert_eq!(sync_wallpapers(&build, &to).unwrap(), 5);
        assert!(to.join("4k/classic.png").is_file() && to.join("pack.txt").is_file() && !to.join("4k/bebox.png").exists());
        assert!(to.join("4k/blueberry-union.jpg").is_file() && to.join("tiles/weave.png").is_file());
        assert_eq!(sync_wallpapers(&build, &to).unwrap(), 0);
        // Converted to WebP: the WebP comes, the JPEG goes.
        std::fs::remove_file(pack.join("4k/blueberry-union.jpg")).unwrap();
        std::fs::write(pack.join("4k/blueberry-union.webp"), "webp").unwrap();
        assert_eq!(sync_wallpapers(&build, &to).unwrap(), 2);
        assert!(to.join("4k/blueberry-union.webp").is_file() && !to.join("4k/blueberry-union.jpg").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn finds_and_installs_newer_programs() {
        let root = std::env::temp_dir().join(format!("olo-upgrade-test-{}", std::process::id()));
        let (from, to) = (root.join("build"), root.join("bin"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        program(&from, "olo-a", 100);
        program(&from, "olo-b", 100);
        program(&from, "olo-b.d", 100);
        std::fs::write(from.join("olo-c"), "not a program").unwrap();
        program(&to, "olo-a", 50);
        program(&to, "olo-b", 200);
        assert_eq!(newer(&from, &to), Some(vec!["olo-b".to_string()]));
        install(&from.join("olo-b"), &to, "olo-b").unwrap();
        assert_eq!(std::fs::read_to_string(to.join("olo-b")).unwrap(), "olo-b");
        assert_eq!(newer(&from, &to), Some(vec![]));
        // Fresh from the linker: wait.
        program(&from, "olo-a", 0);
        assert_eq!(newer(&from, &to), None);
        assert!(replaced(&to.join("olo-b (deleted)"), &to));
        assert!(!replaced(&to.join("olo-b"), &to));
        assert!(!replaced(&from.join("olo-b (deleted)"), &to));
        assert!(!replaced(&to.join("ptyxis (deleted)"), &to));
        assert!(replaced(&to.join("tabula-b (deleted)"), &to));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn old_programs_become_links_to_new_ones() {
        let dir = std::env::temp_dir().join(format!("olo-links-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        program(&dir, "olo-deskbar", 10);
        program(&dir, "tabula-deskbar", 100);
        program(&dir, "olo-tracker", 10);
        program(&dir, "tabula-gone", 100);
        link_old_names(&dir);
        assert_eq!(std::fs::read_link(dir.join("tabula-deskbar")).unwrap(), Path::new("olo-deskbar"));
        assert_eq!(std::fs::read_to_string(dir.join("tabula-deskbar")).unwrap(), "olo-deskbar");
        // Only old names that were there; and an old program with no new
        // one stays.
        assert!(std::fs::symlink_metadata(dir.join("tabula-tracker")).is_err());
        assert!(std::fs::symlink_metadata(dir.join("tabula-gone")).unwrap().is_file());
        link_old_names(&dir);
        assert_eq!(std::fs::read_link(dir.join("tabula-deskbar")).unwrap(), Path::new("olo-deskbar"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A session back from installing a release: what it had heard, that
    /// the release was a newer one, is set right at once; what is heard
    /// of another release, or of none, is left as it is.
    #[test]
    fn what_was_heard_of_the_release_now_installed_is_no_longer_newer() {
        let dir = std::env::temp_dir().join(format!("olo-upgrade-settle-{}", std::process::id()));
        let (bin, share) = (dir.join("bin"), dir.join("share/olo"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&share).unwrap();
        std::fs::write(share.join("version"), "2026.11.26-2f5b8865\n").unwrap();
        let heard = dir.join("heard.json");
        let on_file = |v: serde_json::Value| std::fs::write(&heard, serde_json::to_vec(&v).unwrap()).unwrap();
        let read = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&heard).unwrap()).unwrap();
        on_file(serde_json::json!({ "at": 7, "title": "Olo 2026.11.26 (update 24)", "tag": "v2026.11.26.24", "version": "2026.11.26-2f5b8865", "newer": true }));
        settle_heard(&heard, &bin);
        assert_eq!(read(), serde_json::json!({ "at": 7, "title": "Olo 2026.11.26 (update 24)", "tag": "v2026.11.26.24", "version": "2026.11.26-2f5b8865", "newer": false }));
        // (A later one still: on offer as it was.)
        let later = serde_json::json!({ "at": 9, "title": "Olo 2026.11.27", "tag": "v2026.11.27", "version": "2026.11.27-0a1b2c3d", "newer": true });
        on_file(later.clone());
        settle_heard(&heard, &bin);
        assert_eq!(read(), later);
        // (Nothing on file, or a build with no release's version: nothing done.)
        std::fs::remove_file(&heard).unwrap();
        settle_heard(&heard, &bin);
        assert!(!heard.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The session's release watcher chooses official vs fork from `updates.json`,
    /// propagates summaries and repo metadata into Deskbar's and About Olo's files,
    /// passes `--repo` on install and tag install, clears stale offers on switch,
    /// and ignores invalid non-GitHub fork settings. Talks only to a local HTTP
    /// server (never GitHub).
    #[test]
    fn session_watcher_follows_fork_setting_and_switches_back() {
        use std::io::{Read as _, Write as _};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let requested = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let req_in = requested.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let line = String::from_utf8_lossy(&req).lines().next().unwrap_or_default().to_owned();
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                req_in.lock().unwrap().push(path.clone());
                let body = match path.as_str() {
                    "/repos/benmyles/olo/releases/latest" => serde_json::json!({
                        "version": "2026.12.09-aaaa1111",
                        "tag": "v2026.12.09",
                        "title": "Olo 2026.12.09",
                        "summary": "Official release summary.",
                        "repo": "benmyles/olo",
                        "made": 1_796_800_000u64,
                        "newer": true,
                        "download_bytes": 500_000_000u64,
                    })
                    .to_string(),
                    "/repos/dana/olo/releases/latest" => serde_json::json!({
                        "version": "2026.12.10-bbbb2222",
                        "tag": "v2026.12.10",
                        "checksum": "tested",
                        "title": "Olo 2026.12.10 (dana)",
                        "summary": "Dana fork adds custom notes and fixes.",
                        "repo": "Dana/Olo",
                        "made": 1_796_900_000u64,
                        "newer": true,
                        "download_bytes": 510_000_000u64,
                    })
                    .to_string(),
                    _ => {
                        let head = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(head.as_bytes());
                        continue;
                    }
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body.as_bytes());
            }
        });

        let scratch = crate::test_dir::new("olo-session-fork-");
        let dir = scratch.path();
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(dir.join("share/olo")).unwrap();
        let state = dir.join("state.json");
        let heard = dir.join("heard.json");
        let settings = dir.join("updates.json");
        let install_log = dir.join("install-args.log");

        // Stand-in `olo-release` that fetches from the local test server using --repo
        // and records install invocations.
        let stand_in = bin.join("olo-release");
        let py = [
            "#!/usr/bin/python3",
            "import sys, urllib.request",
            "args = sys.argv[1:]",
            "cmd = args[0]",
            "repo = 'benmyles/olo'",
            "if '--repo' in args:",
            "    repo = args[args.index('--repo') + 1]",
            "if cmd == 'latest':",
            &format!("    url = f'http://{addr}/repos/{{repo}}/releases/latest'"),
            "    with urllib.request.urlopen(url) as r:",
            "        sys.stdout.write(r.read().decode() + '\\n')",
            "elif cmd == 'install':",
            &format!("    with open({:?}, 'a') as f:", install_log.to_str().unwrap()),
            "        f.write(' '.join(args) + '\\n')",
            "    print('{\"doing\":\"downloading\",\"fraction\":0.5}', flush=True)",
            "    print('{\"installed\":[\"olo-deskbar\"],\"version\":\"2026.12.10-bbbb2222\"}', flush=True)",
            "",
        ]
        .join("\n");
        install_stand_in(&stand_in, &py);

        std::fs::write(dir.join("share/olo/version"), "1").unwrap();
        let mut w = Watcher::with_paths(&bin, true, || (state.clone(), heard.clone(), settings.clone())).expect("watcher for installed prefix");
        let read_json = |p: &Path| -> serde_json::Value { std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default() };
        let wait_until = |w: &mut Watcher, what: &str, mut cond: Box<dyn FnMut(&mut Watcher) -> bool>| {
            let until = Instant::now() + Duration::from_secs(10);
            while !cond(w) {
                assert!(Instant::now() < until, "timed out waiting for {what}");
                w.check();
                std::thread::sleep(Duration::from_millis(20));
            }
        };

        // 1. Default (official repository): offers official release and its summary.
        w.install(Some(Choice::Check));
        wait_until(&mut w, "official offer", Box::new({
            let state = state.clone();
            move |_| read_json(&state)["release"]["version"] == "2026.12.09-aaaa1111"
        }));
        let st_off = read_json(&state);
        assert_eq!(st_off["release"]["summary"], "Official release summary.");
        assert!(st_off["release"]["repo"].is_null());
        let h_off = read_json(&heard);
        assert_eq!(h_off["summary"], "Official release summary.");
        assert!(h_off["repo"].is_null());

        // 2. Switch to fork `dana/olo`: stale official offer cleared, fork fetched and offered.
        olo_protocol::updates::UpdateSettings { use_fork: true, fork: "dana/olo".into() }.save_to(&settings).unwrap();
        w.install(Some(Choice::Check));
        assert!(read_json(&state)["release"].is_null(), "stale official offer must clear immediately on switch");
        wait_until(&mut w, "fork offer", Box::new({
            let state = state.clone();
            move |_| read_json(&state)["release"]["version"] == "2026.12.10-bbbb2222"
        }));
        let st_fork = read_json(&state);
        assert_eq!(st_fork["release"]["repo"], "dana/olo");
        assert_eq!(st_fork["release"]["summary"], "Dana fork adds custom notes and fixes.");
        let h_fork = read_json(&heard);
        assert_eq!(h_fork["repo"], "dana/olo");
        assert_eq!(h_fork["summary"], "Dana fork adds custom notes and fixes.");

        // 3. Installing offered release passes `--repo dana/olo` to `olo-release install`.
        assert!(w.install(Some(Choice::Release)).is_empty());
        wait_until(&mut w, "fork install completion", Box::new(|w| w.release_installed().is_some()));

        // 4. Installing a chosen tag while fork is on also passes `--repo dana/olo`.
        assert!(w.install(Some(Choice::Tag("v2026.12.01".into()))).is_empty());
        wait_until(&mut w, "fork tag install completion", Box::new(|w| w.release_installed().is_some()));

        let logged = std::fs::read_to_string(&install_log).unwrap();
        let lines: Vec<&str> = logged.lines().collect();
        assert_eq!(lines.len(), 2, "expected 2 installs, got: {logged}");
        assert!(lines[0].contains("--repo dana/olo"), "offered install missed --repo: {}", lines[0]);
        assert!(lines[1].contains("--tag v2026.12.01") && lines[1].contains("--repo dana/olo"), "tag install missed --repo: {}", lines[1]);

        // 5. Switch back to official: fork offer gone, official fetched again.
        olo_protocol::updates::UpdateSettings { use_fork: false, fork: "dana/olo".into() }.save_to(&settings).unwrap();
        w.install(Some(Choice::Check));
        wait_until(&mut w, "official offer after switching back", Box::new({
            let state = state.clone();
            move |_| read_json(&state)["release"]["version"] == "2026.12.09-aaaa1111"
        }));
        assert!(read_json(&state)["release"]["repo"].is_null());

        // 6. Tampered non-GitHub fork setting falls back to official, never querying a bad repo.
        olo_protocol::updates::UpdateSettings { use_fork: true, fork: "https://evil.example/dana/olo".into() }.save_to(&settings).unwrap();
        let before_count = requested.lock().unwrap().len();
        w.install(Some(Choice::Check));
        wait_until(&mut w, "official fallback for tampered fork", Box::new({
            let requested = requested.clone();
            move |_| requested.lock().unwrap().len() > before_count
        }));
        let last_path = requested.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last_path, "/repos/benmyles/olo/releases/latest");

        // A failed selection must leave the original repository and
        // settings intact. A usable one must not start another install.
        let report = state.with_extension("source.json");
        let choose = |name: &str| Choice::Request(Request { generation: read_json(&report)["generation"].as_str().unwrap().into(), action: Action::Use(Source::Repository(name.into())) });
        let saved = std::fs::read(&settings).unwrap();
        w.install(Some(choose("studio/offline")));
        wait_until(
            &mut w,
            "failed selection",
            Box::new({
                let path = report.clone();
                move |_| read_json(&path)["problem"] == "repo"
            }),
        );
        assert_eq!(read_json(&report)["selected"]["repository"], updates::OFFICIAL_REPO);
        assert_eq!(std::fs::read(&settings).unwrap(), saved);
        w.install(Some(choose("dana/olo")));
        wait_until(
            &mut w,
            "verified selection",
            Box::new({
                let path = state.clone();
                move |_| read_json(&path)["release"]["checksum"] == "tested"
            }),
        );
        assert_eq!(read_json(&report)["selected"]["repository"], "dana/olo");
        assert_eq!(std::fs::read_to_string(install_log).unwrap(), logged);
    }
    #[test]
    fn the_session_watches_only_the_selected_source() {
        let scratch = crate::test_dir::new("olo-source-");
        let root = scratch.path();
        let bin = root.join("bin");
        let share = root.join("share/olo");
        let build = root.join("My Olo/target/release");
        for dir in [&bin, &share, &build] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let state = root.join("offer.json");
        let settings = root.join("updates.json");
        let open = || Watcher::with_paths(&bin, true, || (state.clone(), root.join("heard"), settings.clone())).unwrap();
        let read = || -> serde_json::Value { serde_json::from_slice(&std::fs::read(state.with_extension("source.json")).unwrap_or_default()).unwrap_or_default() };
        let asked = root.join("asked");
        install_stand_in(&bin.join("olo-release"), &format!("#!/bin/sh\n[ \"$1\" = probe ] && exit 0\necho called > {:?}\n", asked));
        std::fs::write(share.join("build-dir"), build.as_os_str().as_encoded_bytes()).unwrap();
        let mut w = open();
        w.install(Some(Choice::Check));
        w.check();
        assert_eq!(read()["selected"]["folder"], build.to_str().unwrap());
        assert!(!asked.exists());
        drop(w);

        // A release installation leaves the old build directory behind.
        std::fs::write(share.join("version"), "10").unwrap();
        std::fs::write(share.join("release.json"), r#"{"repo":"studio/olo","version":"10"}"#).unwrap();
        let mut w = open();
        w.check();
        assert_eq!(read()["selected"]["repository"], "studio/olo");
        assert_eq!(read()["installed"], read()["selected"]);
        assert!(!state.exists());

        // The build may vanish after selection. Do not switch to a
        // repository or accept the earlier offer when it comes back.
        let write_program = |name: &str, machine: u16| {
            let path = build.join(name);
            let mut bytes = [0_u8; 64];
            bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
            bytes[16] = 3;
            bytes[18..20].copy_from_slice(&machine.to_le_bytes());
            std::fs::write(&path, bytes).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::File::open(path).unwrap().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1)).unwrap();
        };
        let machine = match std::env::consts::ARCH {
            "aarch64" => 183,
            "riscv64" => 243,
            _ => 62,
        };
        for name in ["olo-session", "olo-deskbar", "olo-app-server", "olo-preferences", "olo-release"] {
            write_program(name, machine);
        }
        let data = build.join("../../data");
        for name in ["brand/olo-wordmark.png", "words/en.txt", "fonts/NotoSans[wght].ttf", "icons/svg/example.svg"] {
            std::fs::create_dir_all(data.join(name).parent().unwrap()).unwrap();
            std::fs::write(data.join(name), "sample").unwrap();
        }
        let pick = || Choice::Request(Request { generation: read()["generation"].as_str().unwrap().into(), action: Action::Use(Source::Folder(build.clone())) });
        write_program("olo-session", 0);
        w.install(Some(pick()));
        assert_eq!(read()["selected"]["repository"], "studio/olo");
        write_program("olo-session", machine);
        let stale = Choice::Request(Request { generation: read()["generation"].as_str().unwrap().into(), action: Action::Release { tag: "v10".into(), version: "10".into(), checksum: None } });
        w.install(Some(pick()));
        w.check();
        assert!(state.exists());
        let accept = Choice::Request(Request { generation: read()["generation"].as_str().unwrap().into(), action: Action::Build(read()["build"].as_str().unwrap().into()) });
        assert!(w.install(Some(stale)).is_empty());
        let away = root.join("away");
        std::fs::rename(&build, &away).unwrap();
        w.install(Some(Choice::Check));
        w.check();
        assert_eq!(read()["problem"], "missing");
        assert!(!state.exists());
        std::fs::rename(&away, &build).unwrap();
        write_program("olo-session", machine);
        w.install(Some(Choice::Check));
        w.check();
        assert!(state.exists());
        assert!(w.install(Some(accept)).is_empty());
        assert!(!bin.join("olo-session").exists());
        assert!(!asked.exists());
        w.install(Some(Choice::Check));
        w.check();
        let current = || Choice::Request(Request { generation: read()["generation"].as_str().unwrap().into(), action: Action::Build(read()["build"].as_str().unwrap().into()) });
        // A failed cleanup must not publish the folder as installed.
        let sums = share.join("release.sha256");
        std::fs::create_dir(&sums).unwrap();
        w.install(Some(current()));
        assert_eq!(read()["problem"], "save");
        assert_eq!(updates::installed_release_in(root).unwrap().repo.as_deref(), Some("studio/olo"));
        std::fs::remove_dir(&sums).unwrap();
        std::fs::write(&sums, "old checksums").unwrap();
        w.install(Some(Choice::Check));
        w.check();
        assert_eq!(w.install(Some(current())).len(), 5);
        drop(w);
        let _reopened = open();
        assert_eq!(read()["installed"]["folder"], build.to_str().unwrap());
        assert_eq!(read()["selected"], read()["installed"]);
        assert!(!share.join("version").exists());
        assert!(!sums.exists());
        assert!(bin.join("olo-session").is_file());
    }
}
