//! Keep every piece Olo Agent Armada puts on a host in step with a release daemon.
//!
//! When a release build of `olo-armadad` (`is_release == true`, built with `OLO_RELEASE_TAG` /
//! `OLO_RELEASE_VERSION`) starts or hot-upgrades on the account's own daemon:
//!
//! 1. **Skills** (`~/.claude/skills` and `~/.agents/skills`): refresh Olo-marked (`MARKER`)
//!    `SKILL.md` files immediately (never touching person-authored files or symlinks).
//! 2. **Agent Screens** (`~/.local/share/olo/desktop`): when installed and behind the daemon's
//!    exact release `X` (or missing per-agent screen isolation `OLO_SCREENS_STATE`), locate the
//!    `olo-rex-link` helper whose `screen --protocol` reports release `X` (never picking by
//!    mtime) and run `<helper> screen install --tag <X> [--repo <R>] --no-chrome --wait-for-network`
//!    (never `--under-screens`, never `latest`). `R` is the repository that publishes the
//!    daemon's release (`OLO_RELEASE_REPO`): the same tag from another repository is behind
//!    too, and with `R` only a helper whose protocol says `install-repo` is run (an older one
//!    ignores `--repo`). A helper that ends well is believed only once one look at what it
//!    left finds `bin/olo-screen`, per-agent screen isolation, the release's tag and version,
//!    and, where the release names its repository, that repository in the record; anything
//!    else is a failure, and that look is the status published either way.
//!    - While any screen runs, the install exits `4` / `"held"`: record `Held { screens }`,
//!      emit one Activity item for the person, park on a condvar (zero timers), and retry
//!      automatically only when the last holding screen stops (`notify_screen_stopped`).
//!    - If no helper matches `X`, record `NeedsHelper` ("needs the app to connect once") and
//!      emit one Activity item for the person.
//!    - If the install fails, record `Failed { reason }` and emit one Activity item for the
//!      person with the reason and how to retry; never loop automatically until `X` changes
//!      or a person requests a retry (`Request::HostSyncRetry`).
//!    - On success, refresh skills (`olo-screens`) and emit ONE quiet Activity item naming
//!      every piece that moved (`from → to`).
//! 3. **Token Pool** (`~/.local/share/olo/pool`) & **Helper** (`~/.local/share/olo/rex-link`):
//!    inspected and reported in `HostPiecesStatus` and `pending_updates` (carried by the desktop
//!    app, brought along by Set Up Again…).
//! 4. **Dev builds** (`is_release == false`): follow nothing and report nothing pending for a
//!    release mismatch so dev and test daemons never download release archives or fail.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use olo_armada_proto::release::{SCREENS_MISSING, SCREENS_NEWER, build_release_repo, build_release_tag, build_release_version, format_release_name, release_matches, release_matches_from, release_ordering, release_spec};
use olo_armada_proto::{CliKind, EventKind, HostPieceInfo, HostPiecesStatus, PendingPieceUpdate, PieceSyncState, ServerPush, SkillsStand};
use olo_sync::{Condvar, Mutex};

use crate::engine::ArmadaEngine;

/// Environment variable that enables `HostSync` on a scratch daemon (non-default
/// `OLO_ARMADA_STATE_DIR`) for integration tests without ever touching the real account.
pub const TEST_HOST_SYNC_ENV: &str = "OLO_ARMADA_TEST_HOST_SYNC";
/// Test-only override for `OLO_RELEASE_TAG` when `TEST_HOST_SYNC_ENV=1` on a scratch daemon.
pub const TEST_RELEASE_TAG_ENV: &str = "OLO_ARMADA_TEST_RELEASE_TAG";
/// Test-only override for `OLO_RELEASE_VERSION` when `TEST_HOST_SYNC_ENV=1` on a scratch daemon.
pub const TEST_RELEASE_VERSION_ENV: &str = "OLO_ARMADA_TEST_RELEASE_VERSION";
/// Test-only override for `OLO_RELEASE_REPO` when `TEST_HOST_SYNC_ENV=1` on a scratch daemon.
pub const TEST_RELEASE_REPO_ENV: &str = "OLO_ARMADA_TEST_RELEASE_REPO";

/// The daemon's own release identity (or dev build when `is_release == false`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DaemonRelease {
    pub is_release: bool,
    pub tag: Option<String>,
    pub version: Option<String>,
    /// The repository that publishes this release (`owner/name`), where the build says.
    pub repo: Option<String>,
    pub display: Option<String>,
    pub spec: Option<String>,
}

impl DaemonRelease {
    /// Determine this daemon's release identity. Production builds read build-time
    /// `OLO_RELEASE_TAG` / `OLO_RELEASE_VERSION` / `OLO_RELEASE_REPO`; scratch test daemons
    /// with `OLO_ARMADA_TEST_HOST_SYNC=1` may override via `OLO_ARMADA_TEST_RELEASE_*`.
    pub fn for_daemon(home: &Path, state_dir: &Path) -> Self {
        let is_account_own = crate::account_own_daemon(home, state_dir);
        let test_mode = !is_account_own && std::env::var(TEST_HOST_SYNC_ENV).ok().as_deref() == Some("1");
        let given = |name: &str| std::env::var(name).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let (tag, version, repo) = if test_mode {
            (given(TEST_RELEASE_TAG_ENV), given(TEST_RELEASE_VERSION_ENV), given(TEST_RELEASE_REPO_ENV))
        } else {
            (build_release_tag().map(str::to_owned), build_release_version().map(str::to_owned), build_release_repo().map(str::to_owned))
        };
        let is_release = tag.is_some() || version.is_some();
        let display = format_release_name(tag.as_deref(), version.as_deref());
        let spec = release_spec(tag.as_deref(), version.as_deref()).map(str::to_owned);
        Self { is_release, tag, version, repo, display, spec }
    }
}

/// Cached output of `<helper> screen --protocol`.
#[derive(Clone, Debug, Default)]
struct HelperProto {
    release: Option<String>,
    release_version: Option<String>,
    /// Its `screen install` takes `--repo` (capability `install-repo`).
    installs_from_repo: bool,
}

type FileStamp = (u64, SystemTime);

/// One look at the host's pieces ([`HostSync::inspect_release`]).
struct Inspection {
    status: HostPiecesStatus,
    /// The helper whose protocol matches the release, to install with.
    helper: Option<PathBuf>,
    /// Agent Screens are installed and behind the release: an update is due.
    screens_behind: bool,
    /// The installed Agent Screens release's name, as people see it.
    screens_from: Option<String>,
    /// Agent Screens under the prefix, as this look found them.
    screens: ScreensSeen,
}

/// Agent Screens under the prefix as one look found them: `bin/olo-screen` there, keeping
/// each agent's screens apart, and what the prefix's record says (the version from
/// `share/olo/version` where there is one).
#[derive(Debug)]
struct ScreensSeen {
    installed: bool,
    problem: Option<&'static str>,
    isolates: bool,
    tag: Option<String>,
    version: Option<String>,
    repo: Option<String>,
}

/// Mutable state coordinated between the daemon and the background host-sync worker.
struct SyncState {
    enabled: bool,
    release: DaemonRelease,
    status: HostPiecesStatus,
    /// Worker thread is currently running (including parked while `Held`).
    worker_running: bool,
    /// Monotonic counter incremented when a screen stops (wakes a `Held` worker).
    screen_stopped_seq: u64,
    /// Monotonic counter incremented when an operator requests `HostSyncRetry`.
    retry_seq: u64,
    /// Whether `HostSyncRetry` asked for a fresh pass while the worker was already running.
    retry_requested: bool,
    /// Currently running `screen install` child PID so shutdown / `SIGURG` can stop it cleanly.
    active_child_pid: Option<u32>,
    /// Deduplication keys of Activity notices already emitted during this daemon run.
    emitted_notices: Vec<String>,
    /// Cached `<helper> screen --protocol` probes keyed by `(path, len, modified)`.
    helper_cache: HashMap<PathBuf, (FileStamp, HelperProto)>,
    /// Cached `olo-pool-host --release` probe keyed by `(len, modified)`.
    pool_release_cache: Option<(FileStamp, Option<String>)>,
}

/// Manages host-piece inspection and background catch-up for a daemon.
pub struct HostSync {
    state: Mutex<SyncState>,
    wake: Condvar,
    stop: AtomicBool,
}

impl HostSync {
    pub fn new(home: &Path, state_dir: &Path) -> Self {
        let is_account_own = crate::account_own_daemon(home, state_dir);
        let test_mode = !is_account_own && std::env::var(TEST_HOST_SYNC_ENV).ok().as_deref() == Some("1");
        let enabled = is_account_own || test_mode;
        let release = DaemonRelease::for_daemon(home, state_dir);
        let initial = HostPiecesStatus {
            daemon_release: release.display.clone(),
            daemon_release_version: release.version.clone(),
            is_release: release.is_release,
            screens: HostPieceInfo { name: "Agent Screens".into(), ..HostPieceInfo::default() },
            screens_isolate: false,
            pool: HostPieceInfo { name: "Token Pool".into(), ..HostPieceInfo::default() },
            helper: HostPieceInfo { name: "Helper".into(), ..HostPieceInfo::default() },
            skills: HostPieceInfo { name: "Skills".into(), ..HostPieceInfo::default() },
            pending_updates: Vec::new(),
        };
        Self {
            state: Mutex::new(SyncState {
                enabled,
                release,
                status: initial,
                worker_running: false,
                screen_stopped_seq: 0,
                retry_seq: 0,
                retry_requested: false,
                active_child_pid: None,
                emitted_notices: Vec::new(),
                helper_cache: HashMap::new(),
                pool_release_cache: None,
            }),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
        }
    }

    pub fn release(&self) -> DaemonRelease {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).release.clone()
    }

    pub fn enabled(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).enabled
    }

    /// Instant O(1) snapshot of the last inspected host pieces status (zero subprocesses on RPC).
    pub fn snapshot(&self) -> Option<HostPiecesStatus> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.enabled.then(|| st.status.clone())
    }

    /// Start the background catch-up worker after the daemon begins accepting connections.
    pub fn start(self: &Arc<Self>, engine: &Arc<ArmadaEngine>) {
        self.spawn_worker(engine, false);
    }

    /// Operator-requested retry (`Request::HostSyncRetry`): re-inspect all host pieces and
    /// retry any pending/failed Agent Screens catch-up. Returns the current snapshot immediately
    /// after scheduling (or updating synchronously when no install is needed).
    pub fn retry(self: &Arc<Self>, engine: &Arc<ArmadaEngine>) -> HostPiecesStatus {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.enabled {
                return st.status.clone();
            }
            st.retry_seq = st.retry_seq.wrapping_add(1);
            st.retry_requested = true;
            // Clear notice dedup for failed/needs_helper so a fresh retry reports cleanly.
            st.emitted_notices.retain(|k| !k.starts_with("failed:") && !k.starts_with("needs_helper:"));
            if st.worker_running {
                self.wake.notify_all();
                return st.status.clone();
            }
        }
        self.spawn_worker(engine, true);
        self.state.lock().unwrap_or_else(|e| e.into_inner()).status.clone()
    }

    /// Called when any screen stops (`Engine::screens_changed` or `Request::ScreenStop`).
    /// Wakes a `Held` worker with zero timers. Never retries a `Failed` install.
    pub fn notify_screen_stopped(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.enabled {
            return;
        }
        st.screen_stopped_seq = st.screen_stopped_seq.wrapping_add(1);
        if matches!(st.status.screens.sync, PieceSyncState::Held { .. }) {
            self.wake.notify_all();
        }
    }

    /// Cancel any parked worker or in-flight `screen install` child cleanly on daemon stop or
    /// `SIGURG` hot-upgrade.
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let pid = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            self.wake.notify_all();
            st.active_child_pid.take()
        };
        if let Some(pid) = pid
            && pid > 0
        {
            // SAFETY: terminating our own direct child process started by this worker.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }
    }

    fn spawn_worker(self: &Arc<Self>, engine: &Arc<ArmadaEngine>, is_retry: bool) {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.enabled || st.worker_running || self.stop.load(Ordering::SeqCst) {
                return;
            }
            st.worker_running = true;
        }
        let host_sync = Arc::clone(self);
        let weak_engine = Arc::downgrade(engine);
        let spawned = std::thread::Builder::new().name("armada-host-sync".into()).spawn(move || {
            host_sync.worker_loop(weak_engine, is_retry);
        });
        if spawned.is_err() {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.worker_running = false;
        }
    }

    fn worker_loop(&self, weak_engine: Weak<ArmadaEngine>, mut is_retry: bool) {
        struct Guard<'a>(&'a HostSync);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                let mut st = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
                st.worker_running = false;
                st.active_child_pid = None;
            }
        }
        let _guard = Guard(self);
        let mut ever_moved_skills = false;

        loop {
            if self.stop.load(Ordering::SeqCst) {
                return;
            }
            let Some(engine) = weak_engine.upgrade() else { return };
            let release = self.release();

            // 1. Dev build boundary: inspect pieces cleanly without downloading anything or
            //    marking release-mismatch updates pending.
            if !release.is_release {
                let status = self.inspect_all(&engine, &release, None);
                self.publish_status(&engine, status);
                return;
            }

            // 2. Refresh Olo-marked skills immediately for release builds (never touching
            //    person-authored files or symlinks).
            let (skills_moved, skills_err) = self.refresh_skills(&engine);
            ever_moved_skills |= skills_moved;

            // 3. Inspect every host piece (Agent Screens, Token Pool, Helper, Skills).
            let Inspection { mut status, helper: matching_helper, screens_behind, screens_from, .. } = self.inspect_release(&engine, &release, skills_err.as_deref());
            self.publish_status(&engine, status.clone());

            let target_display = release.display.clone().unwrap_or_else(|| "this release".into());
            let target_spec = release.spec.clone().unwrap_or_else(|| target_display.clone());

            if !screens_behind {
                // Agent Screens are either not installed or already at release X.
                if ever_moved_skills {
                    ever_moved_skills = false;
                    let line = format!("Updated host to {target_display}: Skills");
                    self.emit_activity_once(&engine, &format!("updated:{target_display}:skills"), "updated", &target_display, &line, serde_json::json!({ "pieces": ["Skills"] }));
                    engine.broadcast(ServerPush::ProvidersUpdated(engine.provider_configs()));
                }
                // Check if another retry was queued while we ran.
                if self.take_queued_retry() {
                    is_retry = true;
                    continue;
                }
                return;
            }

            // 4. Agent Screens are installed and behind release X: require a helper matching X.
            let Some(helper_path) = matching_helper else {
                status.screens.sync = PieceSyncState::NeedsHelper;
                rebuild_pending(&mut status, &release, engine.screens.stale_installed().as_deref());
                self.publish_status(&engine, status);
                let line = format!("Host update to {target_display} needs Olo Agent Armada to connect once so Agent Screens can update");
                self.emit_activity_once(&engine, &format!("needs_helper:{target_display}"), "needs_helper", &target_display, &line, serde_json::json!({}));
                if self.take_queued_retry() {
                    is_retry = true;
                    continue;
                }
                return;
            };

            // 5. Run `<helper> screen install --tag <X> [--repo <R>] --no-chrome --wait-for-network` (never `--under-screens`).
            let stop_seq_before = self.state.lock().unwrap_or_else(|e| e.into_inner()).screen_stopped_seq;
            status.screens.sync = PieceSyncState::Updating;
            rebuild_pending(&mut status, &release, engine.screens.stale_installed().as_deref());
            self.publish_status(&engine, status);

            let outcome = self.run_screens_install(&engine, &helper_path, &target_spec, release.repo.as_deref());
            if self.stop.load(Ordering::SeqCst) {
                return;
            }
            // (A helper that ends well is believed only once one look at what it left finds
            // the release asked for: one that skips an install it takes for done, ignores
            // `--repo`, or leaves no program ends well too. That look is what is published,
            // whichever way it goes.)
            let (outcome, looked) = match outcome {
                InstallOutcome::Installed => {
                    engine.screens.invalidate_caches();
                    let (skills_after, skills_err2) = self.refresh_skills(&engine);
                    ever_moved_skills |= skills_after;
                    let looked = self.inspect_release(&engine, &release, skills_err2.as_deref());
                    let outcome = match installed_as_asked(&looked.screens, &release, &target_display) {
                        Ok(()) => InstallOutcome::Installed,
                        Err(why) => InstallOutcome::Failed(why),
                    };
                    (outcome, Some(looked.status))
                }
                other => (other, None),
            };

            match outcome {
                InstallOutcome::Installed => {
                    let mut moved = Vec::new();
                    let screens_piece = match &screens_from {
                        Some(from) if from != &target_display => format!("Agent Screens {from} → {target_display}"),
                        _ => format!("Agent Screens {target_display}"),
                    };
                    moved.push(screens_piece);
                    if ever_moved_skills {
                        ever_moved_skills = false;
                        moved.push("Skills".into());
                    }
                    let final_status = looked.unwrap_or_else(|| self.inspect_release(&engine, &release, skills_err.as_deref()).status);
                    self.publish_status(&engine, final_status);
                    let line = format!("Updated host to {target_display}: {}", moved.join(", "));
                    let dedup_key = if is_retry { format!("updated-retry:{target_display}:{}", self.retry_seq()) } else { format!("updated:{target_display}") };
                    self.emit_activity_once(&engine, &dedup_key, "updated", &target_display, &line, serde_json::json!({ "pieces": moved, "screens_updated": true, "screens_from": screens_from }));
                    engine.broadcast(ServerPush::ScreensUpdated(engine.all_screens()));
                    engine.broadcast(ServerPush::ProvidersUpdated(engine.provider_configs()));
                    if self.take_queued_retry() {
                        is_retry = true;
                        continue;
                    }
                    return;
                }
                InstallOutcome::Held(screens) => {
                    let mut held_screens = screens;
                    if held_screens.is_empty() {
                        held_screens = engine.all_screens().into_iter().filter(|s| s.running).map(|s| s.screen_id).collect();
                    }
                    let mut held_status = self.inspect_release(&engine, &release, skills_err.as_deref()).status;
                    held_status.screens.sync = PieceSyncState::Held { screens: held_screens.clone() };
                    rebuild_pending(&mut held_status, &release, engine.screens.stale_installed().as_deref());
                    self.publish_status(&engine, held_status);

                    let named = if held_screens.is_empty() { "running screens".to_owned() } else { held_screens.join(", ") };
                    let line = format!("Agent Screens update to {target_display} is waiting for running screens to stop: {named}");
                    self.emit_activity_once(&engine, &format!("held:{target_display}:{named}"), "held", &target_display, &line, serde_json::json!({ "screens": held_screens }));

                    // Ensure the account's own runtime `olo-screens` folder is also watched via
                    // inotify (agent runs are already watched when started), then park on condvar
                    // with zero timers until screens stop, HostSyncRetry arrives, or shutdown.
                    engine.endpoints.watch_account_screens(&engine, engine.screens.runtime());
                    drop(engine);
                    if !self.wait_while_held(&weak_engine, &release, stop_seq_before) {
                        return;
                    }
                    // Loop around and run the install now that screens have stopped (or retry was asked).
                    continue;
                }
                InstallOutcome::Failed(reason) => {
                    let mut fail_status = looked.unwrap_or_else(|| self.inspect_release(&engine, &release, skills_err.as_deref()).status);
                    fail_status.screens.sync = PieceSyncState::Failed { reason: reason.clone() };
                    rebuild_pending(&mut fail_status, &release, engine.screens.stale_installed().as_deref());
                    let newer = release_ordering(fail_status.screens.release.as_deref(), fail_status.screens.version.as_deref(), release.tag.as_deref(), release.version.as_deref())
                        == Some(std::cmp::Ordering::Greater);
                    let (guidance, recovery) = if !fail_status.screens.installed {
                        ("Choose Set Up Agent Screens in Olo Agent Armada.", SCREENS_MISSING)
                    } else if newer {
                        ("The host has a newer release. Keep that release.", SCREENS_NEWER)
                    } else {
                        ("Press Update in Olo Agent Armada to try again.", reason.as_str())
                    };
                    self.publish_status(&engine, fail_status);

                    let line = format!("Agent Screens update to {target_display} failed: {reason}. {guidance}");
                    self.emit_activity_once(&engine, &format!("failed:{target_display}:{reason}"), "failed", &target_display, &line, serde_json::json!({ "reason": recovery }));

                    // Never loop automatically on failure: exit unless an explicit HostSyncRetry
                    // arrived while we were running.
                    if self.take_queued_retry() {
                        is_retry = true;
                        continue;
                    }
                    return;
                }
            }
        }
    }

    fn take_queued_retry(&self) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let queued = st.retry_requested;
        st.retry_requested = false;
        queued
    }

    fn retry_seq(&self) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).retry_seq
    }

    /// Wait without timers while `Held`. Returns `true` when it is time to attempt the install
    /// again (all holding screens have stopped, or an operator requested `HostSyncRetry`), or
    /// `false` when the daemon is shutting down.
    fn wait_while_held(&self, weak_engine: &Weak<ArmadaEngine>, release: &DaemonRelease, mut seen_stop: u64) -> bool {
        let mut seen_retry = self.state.lock().unwrap_or_else(|e| e.into_inner()).retry_seq;
        loop {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if self.stop.load(Ordering::SeqCst) {
                return false;
            }
            if st.retry_requested || st.retry_seq != seen_retry {
                st.retry_requested = false;
                return true;
            }
            if st.screen_stopped_seq == seen_stop {
                st = self.wake.wait(st).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            seen_stop = st.screen_stopped_seq;
            seen_retry = st.retry_seq;
            drop(st);

            let Some(engine) = weak_engine.upgrade() else { return false };
            engine.screens.invalidate_caches();
            let still_running: Vec<String> = engine.all_screens().into_iter().filter(|s| s.running).map(|s| s.screen_id).collect();
            if still_running.is_empty() {
                return true;
            }
            // Some screens still run: update the holding list and keep waiting.
            let mut status = self.state.lock().unwrap_or_else(|e| e.into_inner()).status.clone();
            if status.screens.sync != (PieceSyncState::Held { screens: still_running.clone() }) {
                status.screens.sync = PieceSyncState::Held { screens: still_running };
                rebuild_pending(&mut status, release, engine.screens.stale_installed().as_deref());
                self.publish_status(&engine, status);
            }
        }
    }

    fn publish_status(&self, engine: &ArmadaEngine, status: HostPiecesStatus) {
        let changed = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let diff = st.status != status;
            st.status = status.clone();
            diff
        };
        if changed {
            engine.broadcast(ServerPush::HostPiecesUpdated(status));
        }
    }

    fn emit_activity_once(&self, engine: &ArmadaEngine, dedup_key: &str, kind: &str, target: &str, summary: &str, extra: serde_json::Value) {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.emitted_notices.iter().any(|k| k == dedup_key) {
                return;
            }
            st.emitted_notices.push(dedup_key.to_owned());
        }
        let mut payload = serde_json::json!({
            "host_update": kind,
            "target": target,
        });
        if let (Some(map), serde_json::Value::Object(ex)) = (payload.as_object_mut(), extra) {
            map.extend(ex);
        }
        for tree in engine.db.list_trees().unwrap_or_default() {
            let _ = engine.emit(&tree.tree_id, None, None, EventKind::DaemonNotice, summary.to_owned(), payload.clone(), None);
        }
    }

    /// Refresh Olo-marked skills in `~/.claude/skills` and `~/.agents/skills`.
    /// Returns `(wrote_any, first_error)`.
    fn refresh_skills(&self, engine: &ArmadaEngine) -> (bool, Option<String>) {
        let carried = crate::skills::carried(engine.screens.bin_dir().is_some());
        let mut wrote_any = false;
        let mut first_err: Option<String> = None;
        for cli in [CliKind::Claude, CliKind::Codex] {
            let Some(folder) = crate::skills::folder(cli, &engine.home_dir, None) else { continue };
            match crate::skills::install(&folder, &carried) {
                Ok(written) if !written.is_empty() => wrote_any = true,
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(folder = %folder.display(), "host-sync skills refresh failed: {e}");
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        }
        (wrote_any, first_err)
    }

    /// Inspect all host pieces for a dev build (`is_release == false`).
    fn inspect_all(&self, engine: &ArmadaEngine, release: &DaemonRelease, skills_err: Option<&str>) -> HostPiecesStatus {
        self.inspect_release(engine, release, skills_err).status
    }

    /// Inspect every host piece, once ([`Inspection`]).
    fn inspect_release(&self, engine: &ArmadaEngine, release: &DaemonRelease, skills_err: Option<&str>) -> Inspection {
        let target_tag = release.tag.as_deref();
        let target_ver = release.version.as_deref();
        let target_display = release.display.clone();

        // --- Agent Screens ---
        let screens_installed = engine.screens.installed();
        let crate::screens::InstalledRelease { tag: sc_tag, version: sc_ver, repo: sc_repo, problem } = engine.screens.installed_meta();
        let screens_isolate = screens_installed && engine.screens.isolates_agent_screens();
        let seen = ScreensSeen { installed: screens_installed, problem, isolates: screens_isolate, tag: sc_tag.clone(), version: sc_ver.clone(), repo: sc_repo.clone() };
        let screens_from = format_release_name(sc_tag.as_deref(), sc_ver.as_deref());
        let screens_is_newer = release_ordering(sc_tag.as_deref(), sc_ver.as_deref(), target_tag, target_ver) == Some(std::cmp::Ordering::Greater);
        // (The same tag from another repository is another release: the daemon's own
        // repository publishes the release it asks for.)
        let screens_current = problem.is_none() && release_matches_from(sc_tag.as_deref(), sc_ver.as_deref(), sc_repo.as_deref(), target_tag, target_ver, release.repo.as_deref());
        let screens_behind = screens_installed && !screens_is_newer && (!screens_isolate || (release.is_release && !screens_current));
        let screens_sync = if !screens_installed {
            PieceSyncState::NotInstalled
        } else if !screens_isolate {
            PieceSyncState::Pending { reason: engine.screens.stale_agent_screens_refusal() }
        } else if release.is_release && screens_behind {
            let target = target_display.as_deref().unwrap_or("this release");
            let reason = match (problem, release.repo.as_deref()) {
                (Some(why), _) => why.to_owned(),
                (_, Some(to)) if !olo_armada_proto::release::same_publisher(sc_repo.as_deref(), Some(to)) => {
                    let from = sc_repo.as_deref().unwrap_or(olo_armada_proto::release::OFFICIAL_RELEASE_REPO);
                    format!("Agent Screens came from {from}, and {to} publishes {target}")
                }
                _ => format!("Agent Screens are behind {target}"),
            };
            PieceSyncState::Pending { reason }
        } else {
            PieceSyncState::Current
        };
        let screens_piece = HostPieceInfo {
            name: "Agent Screens".into(),
            installed: screens_installed,
            release: screens_from.clone(),
            version: sc_ver,
            target_release: target_display.clone(),
            sync: screens_sync,
        };

        // --- Host Helper (`olo-rex-link`) ---
        let (matching_helper, helper_installed, helper_rel) = self.find_helper(&engine.home_dir, release);
        let helper_sync = if !helper_installed && !screens_installed {
            PieceSyncState::NotInstalled
        } else if release.is_release && matching_helper.is_none() {
            PieceSyncState::NeedsHelper
        } else if helper_installed {
            PieceSyncState::Current
        } else {
            PieceSyncState::NotInstalled
        };
        let helper_piece = HostPieceInfo {
            name: "Helper".into(),
            installed: helper_installed,
            release: if matching_helper.is_some() { target_display.clone() } else { helper_rel },
            version: matching_helper.as_ref().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())),
            target_release: target_display.clone(),
            sync: helper_sync,
        };

        // --- Token Pool (`olo-pool-host`) ---
        let pool_piece = self.inspect_pool(engine, release);

        // --- Skills ---
        let carried = crate::skills::carried(engine.screens.bin_dir().is_some());
        let mut any_older = false;
        let mut any_missing = false;
        for cli in [CliKind::Claude, CliKind::Codex] {
            if let Some(folder) = crate::skills::folder(cli, &engine.home_dir, None) {
                match crate::skills::stand(&folder, &carried) {
                    SkillsStand::Older => any_older = true,
                    SkillsStand::NotInstalled => any_missing = true,
                    SkillsStand::Current | SkillsStand::Own | SkillsStand::Unknown => {}
                }
            }
        }
        let skills_sync = if let Some(err) = skills_err {
            PieceSyncState::Failed { reason: err.to_owned() }
        } else if release.is_release && (any_older || any_missing) {
            PieceSyncState::Pending { reason: "Olo skills are behind this release.".into() }
        } else {
            PieceSyncState::Current
        };
        let skills_piece = HostPieceInfo {
            name: "Skills".into(),
            installed: !any_missing,
            release: if any_older || any_missing { None } else { target_display.clone() },
            version: None,
            target_release: target_display.clone(),
            sync: skills_sync,
        };

        let mut status = HostPiecesStatus {
            daemon_release: target_display,
            daemon_release_version: release.version.clone(),
            is_release: release.is_release,
            screens: screens_piece,
            screens_isolate,
            pool: pool_piece,
            helper: helper_piece,
            skills: skills_piece,
            pending_updates: Vec::new(),
        };
        rebuild_pending(&mut status, release, engine.screens.stale_installed().as_deref());
        Inspection { status, helper: matching_helper, screens_behind, screens_from, screens: seen }
    }

    /// Inspect `~/.local/share/olo/rex-link` for a helper whose `screen --protocol` matches `X`
    /// and, where the daemon's release names its repository, says it takes `--repo`: a helper
    /// from before `--repo` ignores it, and installs the official release, or skips an install
    /// of the same tag and version from another repository as done. Never picks a helper by
    /// file modification time.
    fn find_helper(&self, home: &Path, release: &DaemonRelease) -> (Option<PathBuf>, bool, Option<String>) {
        let needs_repo = release.repo.is_some();
        let dir = home.join(".local/share/olo/rex-link");
        let suffix = format!("-{}", std::env::consts::ARCH);
        let Ok(entries) = std::fs::read_dir(&dir) else { return (None, false, None) };
        let mut candidates: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with("olo-rex-link-") && name.ends_with(&suffix) && e.file_type().is_ok_and(|t| t.is_file()) {
                    Some(e.path())
                } else {
                    None
                }
            })
            .collect();
        candidates.sort();
        if candidates.is_empty() {
            return (None, false, None);
        }

        let mut best_reported: Option<String> = None;
        for cand in &candidates {
            let proto = self.probe_helper_protocol(home, cand);
            if let Some(rel) = proto.release.as_deref().or(proto.release_version.as_deref()) {
                let shown = format_release_name(proto.release.as_deref(), proto.release_version.as_deref());
                if let Some(shown) = shown
                    && best_reported.as_ref().is_none_or(|prev| olo_armada_proto::release::compare_release_tags(&shown, prev) == std::cmp::Ordering::Greater)
                {
                    best_reported = Some(shown);
                }
                if release.is_release
                    && release_matches(proto.release.as_deref(), proto.release_version.as_deref(), release.tag.as_deref(), release.version.as_deref())
                    && (proto.installs_from_repo || !needs_repo)
                {
                    return (Some(cand.clone()), true, format_release_name(Some(rel), proto.release_version.as_deref()));
                }
            }
        }
        (None, true, best_reported)
    }

    fn probe_helper_protocol(&self, home: &Path, helper: &Path) -> HelperProto {
        let Ok(meta) = std::fs::metadata(helper) else { return HelperProto::default() };
        let stamp = (meta.len(), meta.modified().unwrap_or(UNIX_EPOCH));
        {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((cached_stamp, proto)) = st.helper_cache.get(helper)
                && *cached_stamp == stamp
            {
                return proto.clone();
            }
        }
        let proto = run_command_bounded(
            olo_armada_proto::fds::command(helper).args(["screen", "--protocol"]).env("HOME", home).stdin(Stdio::null()),
            Duration::from_secs(5),
        )
        .and_then(|out| serde_json::from_slice::<serde_json::Value>(&out).ok())
        .map(|v| HelperProto {
            release: v["release"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
            release_version: v["release_version"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
            installs_from_repo: v["capabilities"].as_array().is_some_and(|caps| caps.iter().any(|c| c == "install-repo")),
        })
        .unwrap_or_default();

        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.helper_cache.insert(helper.to_path_buf(), (stamp, proto.clone()));
        proto
    }

    /// Inspect `~/.local/share/olo/pool` and the running pool (when accessible via `engine.pool`).
    fn inspect_pool(&self, engine: &ArmadaEngine, release: &DaemonRelease) -> HostPieceInfo {
        let pool_bin = engine.home_dir.join(".local/share/olo/pool/olo-pool-host");
        if !pool_bin.is_file() {
            return HostPieceInfo {
                name: "Token Pool".into(),
                installed: false,
                target_release: release.display.clone(),
                sync: PieceSyncState::NotInstalled,
                ..HostPieceInfo::default()
            };
        }
        let link = std::fs::read_link(&pool_bin).ok().map(|p| p.to_string_lossy().into_owned());
        // A desktop pool can answer while the installed host service is
        // stopped. Its release says nothing about the host binary.
        let live = engine.pool.host().and_then(|path| crate::pool::PoolAt::Named(path).ask(&serde_json::json!({ "do": "status" })).ok());
        let live_release = live.as_ref().and_then(|v| v["release"].as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let live_version = live.as_ref().and_then(|v| v["release_version"].as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let disk_release = if live_release.is_some() { None } else { self.probe_pool_release(&engine.home_dir, &pool_bin) };
        let installed_release = live_release.or(disk_release);
        let pool_is_newer = release_ordering(installed_release.as_deref(), live_version.as_deref(), release.tag.as_deref(), release.version.as_deref()) == Some(std::cmp::Ordering::Greater);
        let sync = if !release.is_release
            || pool_is_newer
            || release_matches(installed_release.as_deref(), live_version.as_deref(), release.tag.as_deref(), release.version.as_deref())
        {
            PieceSyncState::Current
        } else {
            PieceSyncState::Pending { reason: "Token Pool on this host is behind the daemon release. Update this host in Olo Agent Armada.".into() }
        };
        HostPieceInfo {
            name: "Token Pool".into(),
            installed: true,
            release: installed_release,
            version: live_version.or(link),
            target_release: release.display.clone(),
            sync,
        }
    }

    fn probe_pool_release(&self, home: &Path, pool_bin: &Path) -> Option<String> {
        let Ok(meta) = std::fs::metadata(pool_bin) else { return None };
        let stamp = (meta.len(), meta.modified().unwrap_or(UNIX_EPOCH));
        {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((cached_stamp, rel)) = &st.pool_release_cache
                && *cached_stamp == stamp
            {
                return rel.clone();
            }
        }
        let rel = run_command_bounded(
            olo_armada_proto::fds::command(pool_bin).arg("--release").env("HOME", home).stdin(Stdio::null()),
            Duration::from_secs(5),
        )
        .and_then(|out| String::from_utf8(out).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.pool_release_cache = Some((stamp, rel.clone()));
        rel
    }

    /// Run `<helper> screen install --tag <spec> [--repo <repo>] --no-chrome --wait-for-network`
    /// (never `--under-screens`, never `latest`). `repo` publishes this daemon's release, so
    /// the tag and its repository come from one build: an Olo the account installed from
    /// another repository can't send the install there. Without one (a release built
    /// without the stamp), the helper chooses the repository itself.
    fn run_screens_install(&self, engine: &ArmadaEngine, helper: &Path, target_spec: &str, repo: Option<&str>) -> InstallOutcome {
        use std::os::unix::process::CommandExt as _;
        let mut cmd = olo_armada_proto::fds::command(helper);
        cmd.args(["screen", "install", "--tag", target_spec]);
        if let Some(repo) = repo {
            cmd.args(["--repo", repo]);
        }
        cmd.args(["--no-chrome", "--wait-for-network"])
            .env("HOME", &engine.home_dir)
            .env("XDG_RUNTIME_DIR", engine.screens.runtime())
            .env("OLO_ARMADA_STATE_DIR", &engine.state_dir)
            .env("OLO_HOST_DESKTOP", engine.screens.prefix())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        // The spawning thread waits for this child below. If the daemon
        // dies during a route wait, the helper must leave with it.
        let parent = std::process::id() as libc::pid_t;
        // SAFETY: only system calls between fork and exec. Check the parent
        // after setting the signal in case it already died.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    libc::_exit(1);
                }
                Ok(())
            });
        }
        let child = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if self.stop.load(Ordering::SeqCst) {
                return InstallOutcome::Failed("host sync stopped".into());
            }
            let child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => return InstallOutcome::Failed(format!("could not start helper: {e}")),
            };
            st.active_child_pid = Some(child.id());
            child
        };
        let output = child.wait_with_output();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active_child_pid = None;
        }
        let output = match output {
            Ok(o) => o,
            Err(e) => return InstallOutcome::Failed(format!("helper failed while running: {e}")),
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        parse_install_outcome(output.status.code(), &stdout, &stderr)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum InstallOutcome {
    Installed,
    Held(Vec<String>),
    Failed(String),
}

/// Whether one look after an install, `seen`, found what `release` asked for: Olo's
/// `bin/olo-screen`, keeping each agent's screens apart, of the release's tag and version,
/// and recorded as from its repository where the release names one. `Err` says what is
/// there instead. This is stricter than the check for an update, where a record that names
/// no repository counts as official and a newer release is left alone: neither shows that
/// this install put the release asked for.
fn installed_as_asked(seen: &ScreensSeen, release: &DaemonRelease, target: &str) -> Result<(), String> {
    if !seen.installed {
        return Err(SCREENS_MISSING.into());
    }
    if !seen.isolates {
        return Err("the helper ended, and Olo on this host still keeps every agent's screens in the account's folder".into());
    }
    if let Some(problem) = seen.problem {
        return Err(problem.into());
    }
    let tag_ok = release.tag.as_deref().is_none_or(|t| seen.tag.as_deref() == Some(t));
    let version_ok = release.version.as_deref().is_none_or(|v| seen.version.as_deref() == Some(v));
    let repo_ok = release.repo.as_deref().is_none_or(|r| seen.repo.as_deref().is_some_and(|have| have.eq_ignore_ascii_case(r)));
    if tag_ok && version_ok && repo_ok {
        return Ok(());
    }
    let here = format_release_name(seen.tag.as_deref(), seen.version.as_deref()).unwrap_or_else(|| "a release it doesn't name".into());
    let recorded = match (&seen.tag, &seen.repo) {
        (_, Some(repo)) => format!(" from {repo}"),
        (None, None) => ", with no release record".into(),
        (Some(_), None) => ", with no repository recorded".into(),
    };
    Err(match release.repo.as_deref() {
        Some(to) => format!("the helper ended without installing {target} from {to}: Agent Screens here are {here}{recorded}"),
        None => format!("the helper ended without installing {target}: Agent Screens here are {here}{recorded}"),
    })
}

fn parse_install_outcome(code: Option<i32>, stdout: &str, stderr: &str) -> InstallOutcome {
    let mut held: Option<Vec<String>> = None;
    let mut last_error: Option<String> = None;
    for line in stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if let Some(arr) = v.get("held").and_then(|h| h.as_array()) {
            let names: Vec<String> = arr.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect();
            held = Some(names);
        }
        if let Some(err) = v.get("error").and_then(|e| e.as_str()).filter(|s| !s.is_empty()) {
            last_error = Some(err.to_owned());
        }
    }
    if code == Some(4) || held.is_some() {
        return InstallOutcome::Held(held.unwrap_or_default());
    }
    if code == Some(0) && last_error.is_none() {
        return InstallOutcome::Installed;
    }
    let fallback = stderr.lines().rev().find(|l| !l.trim().is_empty()).map(|s| s.trim().to_owned()).unwrap_or_else(|| {
        code.map_or_else(|| "stopped by signal".to_owned(), |c| format!("exited with code {c}"))
    });
    InstallOutcome::Failed(last_error.unwrap_or(fallback))
}

/// Rebuild `status.pending_updates` deterministically from each piece's `sync` state.
fn rebuild_pending(status: &mut HostPiecesStatus, release: &DaemonRelease, stale_reason: Option<&str>) {
    let mut pending = Vec::new();
    let to = release.display.clone();

    match &status.screens.sync {
        PieceSyncState::Held { screens } => {
            let named = if screens.is_empty() { "running screens".to_owned() } else { screens.join(", ") };
            pending.push(PendingPieceUpdate {
                piece: "screens".into(),
                name: "Agent Screens".into(),
                from: status.screens.release.clone(),
                to: to.clone(),
                reason: format!("Waiting for running screens to stop: {named}"),
                held_by: screens.clone(),
                failed: false,
                needs_app: false,
            });
        }
        PieceSyncState::NeedsHelper => {
            pending.push(PendingPieceUpdate {
                piece: "screens".into(),
                name: "Agent Screens".into(),
                from: status.screens.release.clone(),
                to: to.clone(),
                reason: "Needs Olo Agent Armada to connect once to install the release helper.".into(),
                held_by: Vec::new(),
                failed: false,
                needs_app: true,
            });
        }
        PieceSyncState::Failed { reason } => {
            pending.push(PendingPieceUpdate {
                piece: "screens".into(),
                name: "Agent Screens".into(),
                from: status.screens.release.clone(),
                to: to.clone(),
                reason: reason.clone(),
                held_by: Vec::new(),
                failed: true,
                needs_app: false,
            });
        }
        PieceSyncState::Pending { reason } => {
            pending.push(PendingPieceUpdate {
                piece: "screens".into(),
                name: "Agent Screens".into(),
                from: status.screens.release.clone(),
                to: to.clone(),
                reason: stale_reason.unwrap_or(reason).to_owned(),
                held_by: Vec::new(),
                failed: false,
                needs_app: false,
            });
        }
        PieceSyncState::Updating => {
            pending.push(PendingPieceUpdate {
                piece: "screens".into(),
                name: "Agent Screens".into(),
                from: status.screens.release.clone(),
                to: to.clone(),
                reason: "Updating Agent Screens in the background…".into(),
                held_by: Vec::new(),
                failed: false,
                needs_app: false,
            });
        }
        PieceSyncState::Current | PieceSyncState::NotInstalled | PieceSyncState::Unknown => {}
    }

    if let PieceSyncState::Pending { reason } | PieceSyncState::Failed { reason } = &status.pool.sync {
        pending.push(PendingPieceUpdate {
            piece: "pool".into(),
            name: "Token Pool".into(),
            from: status.pool.release.clone(),
            to: to.clone(),
            reason: reason.clone(),
            held_by: Vec::new(),
            failed: matches!(status.pool.sync, PieceSyncState::Failed { .. }),
            needs_app: true,
        });
    }

    if matches!(status.helper.sync, PieceSyncState::NeedsHelper) && !pending.iter().any(|p| p.piece == "screens" && p.needs_app) {
        pending.push(PendingPieceUpdate {
            piece: "helper".into(),
            name: "Helper".into(),
            from: status.helper.release.clone(),
            to: to.clone(),
            reason: "Needs Olo Agent Armada to connect once to install the release helper.".into(),
            held_by: Vec::new(),
            failed: false,
            needs_app: true,
        });
    }

    if let PieceSyncState::Pending { reason } | PieceSyncState::Failed { reason } = &status.skills.sync {
        pending.push(PendingPieceUpdate {
            piece: "skills".into(),
            name: "Skills".into(),
            from: status.skills.release.clone(),
            to: to.clone(),
            reason: reason.clone(),
            held_by: Vec::new(),
            failed: matches!(status.skills.sync, PieceSyncState::Failed { .. }),
            needs_app: false,
        });
    }

    status.pending_updates = pending;
}

/// Run a short probe command with a deadline guard so a hung helper never blocks the worker.
fn run_command_bounded(cmd: &mut std::process::Command, limit: Duration) -> Option<Vec<u8>> {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout).take(128 * 1024).read_to_end(&mut buf);
        buf
    });
    let deadline = std::time::Instant::now() + limit;
    let ok = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.success(),
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => break false,
        }
    };
    let buf = reader.join().ok()?;
    ok.then_some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_install_outcome_distinguishes_installed_held_and_failed() {
        assert_eq!(parse_install_outcome(Some(0), "{\"installed\":\"2026.12.10-12345678\",\"changed\":2}\n", ""), InstallOutcome::Installed);
        assert_eq!(
            parse_install_outcome(Some(4), "{\"installed\":\"2026.12.07-9951366e\",\"changed\":0,\"held\":[\"qa@r1\"]}\n", ""),
            InstallOutcome::Held(vec!["qa@r1".into()])
        );
        assert_eq!(
            parse_install_outcome(Some(1), "{\"error\":\"GitHub has no such release\"}\n", ""),
            InstallOutcome::Failed("GitHub has no such release".into())
        );
        assert_eq!(parse_install_outcome(Some(1), "", "network unreachable\n"), InstallOutcome::Failed("network unreachable".into()));
    }
}
