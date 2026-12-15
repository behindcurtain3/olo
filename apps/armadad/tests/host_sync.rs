//! End-to-end host-sync tests on a scratch `olo-armadad` daemon (isolated `$HOME`,
//! `OLO_ARMADA_STATE_DIR`, `OLO_ARMADA_SOCK`, and `XDG_RUNTIME_DIR`; never touching the
//! host's real daemon, pool, screens, or home):
//! 1. Release daemon refreshes Olo-marked skills (keeping person-authored skills untouched),
//!    picks ONLY the helper whose `screen --protocol` matches `X` (never by mtime), installs
//!    Agent Screens with `--tag X --repo R --no-chrome` (never `--under-screens`; `R` the
//!    repository of the daemon's own release, not of the account's Olo), and emits ONE quiet
//!    `updated` Activity item naming every moved piece.
//! 2. Dev build daemon (`is_release == false`) follows nothing, invokes no installer, and
//!    marks nothing pending for a release mismatch.
//! 3. Missing matching helper (even with a newer-mtime older helper) records `NeedsHelper`
//!    and emits a `WantsYou` Activity item without running the older helper.
//! 4. Running screen holds Agent Screens (`Held`), emits a `WantsYou` Activity item, parks
//!    with zero timers, and completes automatically when the holding screen stops.
//! 5. Failed install emits a `WantsYou` Activity item once and does NOT auto-retry on screen
//!    events, retrying only when an operator calls `Request::HostSyncRetry`.
//! 6. Installed Token Pool behind `X` reports `from → to` in `DaemonStatus.host_pieces` and
//!    `pending_updates` (with `needs_app: true`).
//! 7. Agent Screens of the daemon's tag from another repository (or from a record naming
//!    none) are updated from the daemon's repository, and only by a helper whose protocol
//!    says `install-repo`, whichever helper of that tag sorts first.
//! 8. A fork's screens at the official daemon's tag and version are replaced the same way,
//!    and a helper that ends well is believed only once the screens it left are that release:
//!    unchanged, without `bin/olo-screen` or without their record, the install has failed.

#[path = "../src/test_dir.rs"]
mod test_dir;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use olo_armada_proto::activity::{ActivityKind, ActivityPage, ActivityTarget};
use olo_armada_proto::{
    AuthLevel, CallerContext, DaemonStatus, PieceSyncState, Request, ResponseData, RpcEnvelope, RpcReply, ServerPush, UserIdentity, WIRE_LEVEL,
    presence::{PRESENT_HEADER, Presenting},
};

/// Upper bound guarding test wait loops against an actual hang (never a timing assertion).
const HANG_GUARD: Duration = Duration::from_secs(60);

struct FakeSession {
    child: Child,
}

impl FakeSession {
    fn spawn(session_bin: &Path, rt: &Path, screen_name: &str) -> Self {
        let mut cmd = Command::new(session_bin);
        cmd.arg("600")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("XDG_RUNTIME_DIR", rt)
            .env("OLO_SCREEN", screen_name)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: `setsid()` is async-signal-safe with no preconditions.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Self { child: cmd.spawn().expect("spawn fake olo-session") }
    }

    fn pid(&self) -> i32 {
        self.child.id() as i32
    }
}

impl Drop for FakeSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct ScratchHost {
    dir: test_dir::TestDir,
    home: PathBuf,
    state: PathBuf,
    runtime: PathBuf,
    sock: PathBuf,
    child: Option<Child>,
    deadline: Instant,
    /// The repository the daemon's release says it is published by.
    release_repo: Option<&'static str>,
}

impl Drop for ScratchHost {
    fn drop(&mut self) {
        self.stop_daemon();
    }
}

impl ScratchHost {
    fn new(tag: &str) -> Self {
        let dir = test_dir::TestDir::new(tag);
        let home = dir.join("h");
        let state = dir.join("s");
        let runtime = dir.join("rt");
        for d in [&home, &state, &runtime, &runtime.join("olo-screens")] {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(d).unwrap();
        }
        let sock = state.join("armadad.sock");
        Self { dir, home, state, runtime, sock, child: None, deadline: Instant::now() + HANG_GUARD, release_repo: None }
    }

    fn stop_daemon(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn start_daemon(&mut self, host_sync: bool, release_tag: Option<&str>, release_version: Option<&str>) {
        self.stop_daemon();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_olo-armadad"));
        cmd.arg("daemon")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.home)
            .env("USER", "dana")
            .env("LOGNAME", "dana")
            .env("OLO_ARMADA_STATE_DIR", &self.state)
            .env("OLO_ARMADA_SOCK", &self.sock)
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if host_sync {
            cmd.env("OLO_ARMADA_TEST_HOST_SYNC", "1");
        }
        if let Some(t) = release_tag {
            cmd.env("OLO_ARMADA_TEST_RELEASE_TAG", t);
        }
        if let Some(v) = release_version {
            cmd.env("OLO_ARMADA_TEST_RELEASE_VERSION", v);
        }
        if let Some(r) = self.release_repo {
            cmd.env("OLO_ARMADA_TEST_RELEASE_REPO", r);
        }
        self.child = Some(cmd.spawn().expect("spawn scratch olo-armadad"));
        let by = self.deadline;
        while self.ask(Request::DaemonStatus).is_none_or(|r| !r.ok) {
            assert!(Instant::now() < by, "scratch daemon never answered");
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// Seed project `"p"` in SQLite while host sync is disabled so Activity notices have a
    /// project to record onto when the release daemon starts.
    fn seed_project(&mut self) {
        self.start_daemon(false, None, None);
        let made = self
            .ask(Request::ProjectCreate { name: "p".into(), root_cwd: self.dir.to_string_lossy().into_owned(), make_folder: false })
            .expect("daemon answers ProjectCreate");
        assert!(made.ok, "ProjectCreate failed: {:?}", made.error);
        self.stop_daemon();
    }

    fn remaining(&self) -> Duration {
        let left = self.deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "host sync did not finish");
        left
    }

    fn user(handle: &str) -> UserIdentity {
        UserIdentity {
            handle: handle.into(),
            email: String::new(),
            display_name: handle.into(),
            // SAFETY: `getuid()` has no preconditions.
            auth_level: AuthLevel::LocalPeer { uid: unsafe { libc::getuid() } },
        }
    }

    fn ask(&self, request: Request) -> Option<RpcReply> {
        let caller = CallerContext { user: Some(Self::user("dana")), ..Default::default() };
        olo_armadad::server::unix_rpc_within(&self.sock, &RpcEnvelope { id: 1, caller, request }, WIRE_LEVEL, self.remaining()).ok()
    }

    fn subscribe(&self, handle: &str) -> BufReader<UnixStream> {
        let mut stream = UnixStream::connect(&self.sock).unwrap();
        stream.set_write_timeout(Some(self.remaining())).unwrap();
        let app = Presenting { user: Some(Self::user(handle)), wire: WIRE_LEVEL, ..Default::default() };
        writeln!(stream, "{PRESENT_HEADER} {}", serde_json::to_string(&app).unwrap()).unwrap();
        let mut pushes = BufReader::new(stream);
        assert!(matches!(self.next_push(&mut pushes), ServerPush::Present { .. }));
        pushes
    }

    fn next_push(&self, pushes: &mut BufReader<UnixStream>) -> ServerPush {
        pushes.get_ref().set_read_timeout(Some(self.remaining())).unwrap();
        let mut line = String::new();
        pushes.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn status(&self) -> DaemonStatus {
        let reply = self.ask(Request::DaemonStatus).expect("daemon answers DaemonStatus");
        assert!(reply.ok, "DaemonStatus failed: {:?}", reply.error);
        match reply.data {
            Some(ResponseData::DaemonStatus(st)) => st,
            other => panic!("unexpected DaemonStatus payload: {other:?}"),
        }
    }

    fn wait_status(&self, label: &str, pred: impl Fn(&DaemonStatus) -> bool) -> DaemonStatus {
        let by = self.deadline;
        loop {
            let st = self.status();
            if pred(&st) {
                return st;
            }
            assert!(Instant::now() < by, "timed out waiting for {label}; last status: {:?}", st.host_pieces);
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    fn wait_screens(&self, label: &str, pred: impl Fn(&[olo_armada_proto::RemoteScreenInfo]) -> bool) -> Vec<olo_armada_proto::RemoteScreenInfo> {
        let by = self.deadline;
        loop {
            let screens = match self.ask(Request::ScreenList).and_then(|r| r.data) {
                Some(ResponseData::Screens(screens)) => screens,
                _ => Vec::new(),
            };
            if pred(&screens) {
                return screens;
            }
            assert!(Instant::now() < by, "timed out waiting for {label}; last screens: {screens:?}");
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    fn activity_items(&self) -> ActivityPage {
        let reply = self
            .ask(Request::ActivityList {
                tree_id: "p".into(),
                kinds: Vec::new(),
                archived: false,
                before_seq: None,
                limit: 50,
                news_after: None,
                sort: None,
                skip: 0,
            })
            .expect("daemon answers ActivityList");
        assert!(reply.ok, "ActivityList failed: {:?}", reply.error);
        match reply.data {
            Some(ResponseData::Activity(page)) => page,
            other => panic!("unexpected ActivityList payload: {other:?}"),
        }
    }

    /// The project's Activity once `pred` holds, as items come after the status they go with.
    fn wait_activity(&self, label: &str, pred: impl Fn(&ActivityPage) -> bool) -> ActivityPage {
        let by = self.deadline;
        loop {
            let page = self.activity_items();
            if pred(&page) {
                return page;
            }
            assert!(Instant::now() < by, "timed out waiting for {label}; last items: {:?}", page.items);
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    fn seed_desktop(&self, version: &str, tag: Option<&str>, isolates: bool) {
        let desktop = self.home.join(".local/share/olo/desktop");
        std::fs::create_dir_all(desktop.join("bin")).unwrap();
        std::fs::create_dir_all(desktop.join("share/olo")).unwrap();
        let script = if isolates {
            "#!/bin/sh\n# OLO_SCREENS_STATE\nexit 0\n"
        } else {
            "#!/bin/sh\n# legacy build without per-run screen state\nexit 0\n"
        };
        let bin = desktop.join("bin/olo-screen");
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(desktop.join("share/olo/version"), format!("{version}\n")).unwrap();
        let rel_path = desktop.join("share/olo/release.json");
        if let Some(t) = tag {
            std::fs::write(rel_path, serde_json::json!({ "version": version, "tag": t }).to_string()).unwrap();
        } else {
            let _ = std::fs::remove_file(rel_path);
        }
    }

    fn install_helper(&self, id: &str, body: &str) -> PathBuf {
        let dir = self.home.join(".local/share/olo/rex-link");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("olo-rex-link-{id}-{}", std::env::consts::ARCH));
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
}

fn write_exec(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn release_daemon_syncs_skills_picks_helper_by_protocol_and_updates_screens_to_exact_tag() {
    let mut host = ScratchHost::new("release-ok");
    host.seed_project();
    host.seed_desktop("2026.12.07-9951366e", None, false);

    // Seed an Olo-marked older skill AND a person-authored skill that must remain untouched.
    let claude_skills = host.home.join(".claude/skills");
    std::fs::create_dir_all(claude_skills.join("olo-agent-armada")).unwrap();
    std::fs::write(
        claude_skills.join("olo-agent-armada/SKILL.md"),
        "<!-- Kept up to date by Olo; old -->\n# Outdated Olo skill\n",
    )
    .unwrap();
    std::fs::create_dir_all(claude_skills.join("my-custom")).unwrap();
    std::fs::write(claude_skills.join("my-custom/SKILL.md"), "# Hand-written by Dana\n").unwrap();

    let calls_log = host.dir.join("calls.log");
    let wrong_flag = host.dir.join("wrong-helper.flag");

    // Matching helper created FIRST (older mtime): responds with v2026.12.10.3 and installs it.
    let match_script = format!(
        r#"#!/bin/sh
set -eu
if [ "$1" = "screen" ] && [ "${{2:-}}" = "--protocol" ]; then
  printf '{{"protocol":1,"release":"v2026.12.10.3","release_version":"2026.12.10-bbbbbbbb","capabilities":["screens-state","install-repo"]}}\n'
  exit 0
fi
printf '%s\n' "$*" >> '{}'
case " $* " in
  *" --under-screens "*) printf '{{"error":"forbidden --under-screens"}}\n'; exit 1 ;;
esac
if [ "$1" = "screen" ] && [ "${{2:-}}" = "install" ]; then
  desktop="$HOME/.local/share/olo/desktop"
  printf '#!/bin/sh\n# OLO_SCREENS_STATE\nexit 0\n' > "$desktop/bin/olo-screen"
  chmod 755 "$desktop/bin/olo-screen"
  printf '2026.12.10-bbbbbbbb\n' > "$desktop/share/olo/version"
  printf '{{"version":"2026.12.10-bbbbbbbb","tag":"v2026.12.10.3","repo":"dana/olo"}}\n' > "$desktop/share/olo/release.json"
  printf '{{"installed":"2026.12.10-bbbbbbbb","changed":1}}\n'
  exit 0
fi
exit 1
"#,
        calls_log.display()
    );
    let _match_path = host.install_helper("0000match", &match_script);

    // Older helper created SECOND (newer mtime + lexicographically later) to prove selection
    // NEVER picks by mtime or name.
    let old_script = format!(
        r#"#!/bin/sh
set -eu
if [ "$1" = "screen" ] && [ "${{2:-}}" = "--protocol" ]; then
  printf '{{"protocol":1,"release":"v2026.12.07","release_version":"2026.12.07-9951366e","capabilities":[]}}\n'
  exit 0
fi
printf 'WRONG\n' > '{}'
exit 1
"#,
        wrong_flag.display()
    );
    let _old_path = host.install_helper("zzzzold", &old_script);

    // The daemon's release is a fork's, and the account's own Olo came from the official
    // repository: the install asks the fork, where the daemon's tag is.
    let olo = host.home.join(".local/share/olo");
    std::fs::write(olo.join("release.json"), r#"{"version":"2026.12.09-cccccccc","tag":"v2026.12.09","repo":"benmyles/olo"}"#).unwrap();
    host.release_repo = Some("dana/olo");
    host.start_daemon(true, Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb"));

    let st = host.wait_status("screens synced to v2026.12.10.3", |s| {
        s.host_pieces.as_ref().is_some_and(|hp| hp.screens.sync == PieceSyncState::Current && hp.screens_isolate)
    });
    assert!(st.is_release);
    assert_eq!(st.release_tag.as_deref(), Some("v2026.12.10.3"));
    assert_eq!(st.release_repo.as_deref(), Some("dana/olo"));
    let hp = st.host_pieces.as_ref().unwrap();
    assert_eq!(hp.screens.release.as_deref(), Some("v2026.12.10.3"));
    assert!(hp.pending_updates.is_empty(), "expected no pending updates: {:?}", hp.pending_updates);

    assert!(!wrong_flag.exists(), "older helper with newer mtime must never be invoked");
    let calls = std::fs::read_to_string(&calls_log).expect("matching helper logged its call");
    assert_eq!(calls.lines().collect::<Vec<_>>(), vec!["screen install --tag v2026.12.10.3 --repo dana/olo --no-chrome --wait-for-network"]);

    // Skills refreshed (Olo-marked updated; custom skill untouched).
    let refreshed = std::fs::read_to_string(claude_skills.join("olo-agent-armada/SKILL.md")).unwrap();
    assert!(!refreshed.contains("Outdated Olo skill"), "Olo-marked skill was not refreshed");
    assert_eq!(std::fs::read_to_string(claude_skills.join("my-custom/SKILL.md")).unwrap(), "# Hand-written by Dana\n");

    // ONE quiet `updated` Activity item naming every piece that moved, excluded from unseen/news.
    let page = host.wait_activity("host update", |page| page.items.iter().any(|i| i.target == ActivityTarget::HostUpdate));
    let updated_items: Vec<_> = page.items.iter().filter(|i| i.target == ActivityTarget::HostUpdate).collect();
    assert_eq!(updated_items.len(), 1, "expected one quiet updated item, got: {updated_items:?}");
    assert_eq!(updated_items[0].kind, ActivityKind::Agent);
    assert!(updated_items[0].line.contains("Agent Screens v2026.12.07 → v2026.12.10.3"), "{}", updated_items[0].line);
    assert!(updated_items[0].line.contains("Skills"), "{}", updated_items[0].line);
    assert_eq!(page.unseen, 0, "quiet host update must not increment unseen count");
    assert!(page.news.is_empty(), "quiet host update must not alert in news");

    // Verify `oa status --json` surfaces `host_pieces` and `pending_updates`.
    let out = Command::new(env!("CARGO_BIN_EXE_olo-armadad"))
        .args(["status", "--json"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &host.home)
        .env("USER", "dana")
        .env("LOGNAME", "dana")
        .env("OLO_ARMADA_STATE_DIR", &host.state)
        .env("OLO_ARMADA_SOCK", &host.sock)
        .env("XDG_RUNTIME_DIR", &host.runtime)
        .output()
        .expect("run oa status --json");
    assert!(out.status.success(), "status --json failed: {}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let ds = &v["data"]["data"];
    assert_eq!(ds["is_release"], true, "unexpected status --json: {v}");
    assert_eq!(ds["release_tag"], "v2026.12.10.3");
    assert_eq!(ds["release_repo"], "dana/olo");
    assert_eq!(ds["host_pieces"]["screens"]["release"], "v2026.12.10.3");
    assert_eq!(ds["host_pieces"]["pending_updates"].as_array().unwrap().len(), 0);
}

/// The host's screens run the official release of the tag a fork's daemon was built for
/// (or the same release with a record from before Olo recorded the repository): the daemon
/// installs its own repository's release over it. It runs only a helper that says it takes
/// `--repo` (`install-repo`), whichever of two helpers of that tag sorts first: an older
/// helper ignores `--repo` and would put the official release back. With no such helper,
/// it asks for Armada to connect once.
#[test]
fn a_forks_daemon_replaces_the_official_screens_of_its_tag_using_a_helper_that_takes_repo() {
    for (case, (record_repo, helpers)) in
        [(Some("benmyles/olo"), &["0000decoy", "zzzzfork"][..]), (None, &["0000fork", "zzzzdecoy"][..]), (Some("benmyles/olo"), &["0000decoy"][..])].into_iter().enumerate()
    {
        let mut host = ScratchHost::new(&format!("same-tag-{case}"));
        host.seed_project();
        host.seed_desktop("2026.12.10-aaaaaaaa", Some("v2026.12.10.3"), true);
        let record = host.home.join(".local/share/olo/desktop/share/olo/release.json");
        if let Some(repo) = record_repo {
            std::fs::write(&record, serde_json::json!({ "version": "2026.12.10-aaaaaaaa", "tag": "v2026.12.10.3", "repo": repo }).to_string()).unwrap();
        }
        let calls_log = host.dir.join("calls.log");
        let decoy_flag = host.dir.join("decoy.flag");
        // (The official helper of the tag, from before `--repo`.)
        let decoy = format!(
            r#"#!/bin/sh
if [ "$1" = "screen" ] && [ "${{2:-}}" = "--protocol" ]; then
  printf '{{"protocol":1,"release":"v2026.12.10.3","release_version":"2026.12.10-aaaaaaaa","capabilities":["screens-state"]}}\n'
  exit 0
fi
printf '%s\n' "$*" > '{}'
exit 1
"#,
            decoy_flag.display()
        );
        let fork = format!(
            r#"#!/bin/sh
set -eu
if [ "$1" = "screen" ] && [ "${{2:-}}" = "--protocol" ]; then
  printf '{{"protocol":1,"release":"v2026.12.10.3","release_version":"2026.12.10-bbbbbbbb","capabilities":["screens-state","install-repo"]}}\n'
  exit 0
fi
printf '%s\n' "$*" >> '{}'
desktop="$HOME/.local/share/olo/desktop"
printf '2026.12.10-bbbbbbbb\n' > "$desktop/share/olo/version"
printf '{{"version":"2026.12.10-bbbbbbbb","tag":"v2026.12.10.3","repo":"dana/olo"}}\n' > "$desktop/share/olo/release.json"
printf '{{"installed":"2026.12.10-bbbbbbbb","changed":1}}\n'
"#,
            calls_log.display()
        );
        for id in helpers {
            host.install_helper(id, if id.ends_with("decoy") { &decoy } else { &fork });
        }
        host.release_repo = Some("dana/olo");
        host.start_daemon(true, Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb"));

        // (`installed`: what the daemon found, not the status it starts with.)
        let st = host.wait_status("Agent Screens updated, failed or waiting for a helper", |s| {
            s.host_pieces.as_ref().is_some_and(|hp| hp.screens.installed && matches!(hp.screens.sync, PieceSyncState::Current | PieceSyncState::Failed { .. } | PieceSyncState::NeedsHelper))
        });
        let hp = st.host_pieces.as_ref().unwrap();
        assert!(!decoy_flag.exists(), "case {case}: the helper from before --repo ran: {:?}", std::fs::read_to_string(&decoy_flag));
        if helpers.len() == 1 {
            assert_eq!(hp.screens.sync, PieceSyncState::NeedsHelper, "case {case}");
            assert!(!calls_log.exists());
            continue;
        }
        assert_eq!(hp.screens.sync, PieceSyncState::Current, "case {case}: {:?}", hp.screens);
        let calls = std::fs::read_to_string(&calls_log).unwrap_or_else(|_| panic!("case {case}: the official screens of the daemon's tag were taken for the fork's"));
        assert_eq!(calls.lines().collect::<Vec<_>>(), vec!["screen install --tag v2026.12.10.3 --repo dana/olo --no-chrome --wait-for-network"], "case {case}");
        let installed: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        assert_eq!((installed["repo"].as_str(), installed["version"].as_str()), (Some("dana/olo"), Some("2026.12.10-bbbbbbbb")), "case {case}");
        assert!(hp.pending_updates.is_empty(), "case {case}: {:?}", hp.pending_updates);
    }
}

/// The other way round: the host's screens are a fork's release of the very tag and version
/// an official daemon was built for. A helper from before `--repo` would skip the install
/// as done, so the daemon runs only one that says `install-repo`, sorted first or not. And a
/// helper that ends well is believed only once the screens it left are the official release
/// of that tag and version: one that changes nothing, takes `bin/olo-screen` away, or leaves
/// the version without its record is a failure, said once, with no "updated" notice.
#[test]
fn an_official_daemon_replaces_a_forks_screens_of_its_tag_and_version_and_checks_it_did() {
    // (The helpers here say `install-repo` and end well, as one that installs does; each
    // leaves the prefix its own way.)
    let installs = r#"printf '{"version":"2026.12.10-bbbbbbbb","tag":"v2026.12.10.3","repo":"benmyles/olo"}\n' > "$HOME/.local/share/olo/desktop/share/olo/release.json""#;
    let takes_the_program = r#"rm -f "$HOME/.local/share/olo/desktop/bin/olo-screen""#;
    let takes_the_record = r#"rm -f "$HOME/.local/share/olo/desktop/share/olo/release.json""#;
    let newer = format!("{installs}\ncd \"$HOME/.local/share/olo/desktop/share/olo\" && sed -i s/2026.12.10/2026.12.11/g version release.json");
    let shared = format!("{installs}\nprintf '#!/bin/sh\\nexit 0\\n' > \"$HOME/.local/share/olo/desktop/bin/olo-screen\"");
    let conflict = installs.replace("bbbbbbbb", "dddddddd");
    let oversized = format!("{installs}\nprintf '%65536s' ' ' >> \"$HOME/.local/share/olo/desktop/share/olo/release.json\"");
    let cases = [
        (&[("0000decoy", ""), ("zzzzofficial", installs)][..], None),
        (&[("0000idle", "")][..], Some("Agent Screens here are v2026.12.10.3 from dana/olo")),
        (&[("0000newer", newer.as_str())][..], Some("v2026.12.11.3")),
        (&[("0000shared", shared.as_str())][..], Some("account's folder")),
        (&[("0000noprogram", takes_the_program)][..], Some("no bin/olo-screen")),
        (&[("0000norecord", takes_the_record)][..], Some("Agent Screens here are v2026.12.10, with no release record")),
        (&[("0000conflict", conflict.as_str())][..], Some("versions disagree")),
        (&[("0000large", oversized.as_str())][..], Some("release.json")),
    ];
    for (case, (helpers, fails)) in cases.into_iter().enumerate() {
        let mut host = ScratchHost::new(&format!("fork-to-official-{case}"));
        host.seed_project();
        host.seed_desktop("2026.12.10-bbbbbbbb", Some("v2026.12.10.3"), true);
        let record = host.home.join(".local/share/olo/desktop/share/olo/release.json");
        std::fs::write(&record, serde_json::json!({ "version": "2026.12.10-bbbbbbbb", "tag": "v2026.12.10.3", "repo": "dana/olo" }).to_string()).unwrap();
        let calls_log = host.dir.join("calls.log");
        let decoy_flag = host.dir.join("decoy.flag");
        // Hold the helper until the daemon acknowledges our subscription.
        let path = host.home.join("go");
        let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: name points to a live, NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let mut go = std::fs::OpenOptions::new().read(true).write(true).open(path).unwrap();
        let protocol = |caps: &str| format!(r#"printf '{{"protocol":1,"release":"v2026.12.10.3","release_version":"2026.12.10-bbbbbbbb","capabilities":[{caps}]}}\n'"#);
        for (id, does) in helpers {
            // (The decoy is a helper from before `--repo`: it takes the install for done, as
            // one did.)
            let (caps, log, changed) = if id.ends_with("decoy") {
                (r#""screens-state""#, format!("printf '%s\\n' \"$*\" > '{}'", decoy_flag.display()), 0)
            } else {
                (r#""screens-state","install-repo""#, format!("printf '%s\\n' \"$*\" >> '{}'", calls_log.display()), i32::from(!does.is_empty()))
            };
            let body = format!(
                "#!/bin/sh\nif [ \"$1\" = screen ] && [ \"${{2:-}}\" = --protocol ]; then\n  {}\n  exit 0\nfi\n{log}\nread go < \"$HOME/go\" || exit 1\n{does}\nprintf '{{\"installed\":\"2026.12.10-bbbbbbbb\",\"changed\":{changed}}}\\n'\n",
                protocol(caps)
            );
            host.install_helper(id, &body);
        }
        host.release_repo = Some("benmyles/olo");
        host.start_daemon(true, Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb"));

        let mut pushes = host.subscribe("dana");
        writeln!(go, "go").unwrap();
        host.wait_status("a helper to run", |_| calls_log.exists() || decoy_flag.exists());
        let st = host.wait_status("the install's outcome", |s| s.host_pieces.as_ref().is_some_and(|hp| hp.screens.sync != PieceSyncState::Updating));
        let hp = st.host_pieces.as_ref().unwrap();
        assert!(!decoy_flag.exists(), "case {case}: the helper from before --repo ran: {:?}", std::fs::read_to_string(&decoy_flag));
        let calls = std::fs::read_to_string(&calls_log).unwrap();
        assert_eq!(calls.lines().collect::<Vec<_>>(), vec!["screen install --tag v2026.12.10.3 --repo benmyles/olo --no-chrome --wait-for-network"], "case {case}");
        // (The notice comes after the status it goes with.)
        let page = host.wait_activity("the install's notice", |page| page.items.iter().any(|i| i.target == ActivityTarget::HostUpdate));
        let notices: Vec<_> = page.items.iter().filter(|i| i.target == ActivityTarget::HostUpdate).collect();
        assert_eq!(notices.len(), 1, "case {case}: {notices:?}");
        // Success ends with the provider refresh. On failure, a second app
        // joining after the notice puts a marker on the same push queue.
        let _second = fails.map(|_| host.subscribe("kim"));
        let mut updates = 0;
        loop {
            match host.next_push(&mut pushes) {
                ServerPush::ScreensUpdated(_) => updates += 1,
                ServerPush::ProvidersUpdated(_) if fails.is_none() => break,
                ServerPush::PresenceUpdated(people) if people.iter().any(|p| p.handle == "kim") => break,
                _ => {}
            }
        }
        assert_eq!(updates, usize::from(fails.is_none()), "case {case}: unexpected screen refresh");
        match fails {
            None => {
                assert_eq!(hp.screens.sync, PieceSyncState::Current, "case {case}: {:?}", hp.screens);
                let installed: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
                assert_eq!(installed["repo"], "benmyles/olo", "case {case}");
                assert!(hp.pending_updates.is_empty(), "case {case}: {:?}", hp.pending_updates);
                assert!(notices[0].line.starts_with("Updated host to v2026.12.10.3"), "case {case}: {}", notices[0].line);
            }
            Some(why) => {
                let PieceSyncState::Failed { reason } = &hp.screens.sync else { panic!("case {case}: an install that left {why:?} was taken for done: {:?}", hp.screens) };
                assert!(reason.contains(why), "case {case}: {reason}");
                if !hp.screens.installed {
                    assert!(notices[0].line.contains("Set Up Agent Screens"), "{}", notices[0].line);
                    assert!(!notices[0].line.contains("Press Update"));
                }
                assert_eq!(notices[0].kind, ActivityKind::WantsYou, "case {case}: {notices:?}");
                assert!(notices[0].line.contains("failed") && notices[0].line.contains(why), "case {case}: {}", notices[0].line);
            }
        }
    }
}

#[test]
fn stopping_armada_ends_the_screen_installs_network_wait() {
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixListener;

    let mut host = ScratchHost::new("wait");
    host.seed_desktop("2026.12.07-9951366e", None, false);
    let ready = UnixListener::bind(host.home.join("waiting")).unwrap();
    host.install_helper(
        "waiting",
        r#"#!/usr/bin/python3 -I
import os, socket, sys
if sys.argv[1:] == ["screen", "--protocol"]:
    print('{"protocol":1,"release":"v2026.12.10.3","release_version":"2026.12.10-bbbbbbbb","capabilities":["screens-state"]}')
else:
    with socket.socket(socket.AF_UNIX) as sock:
        sock.connect(os.path.join(os.environ["HOME"], "waiting"))
        sock.sendall(b"W" if "--wait-for-network" in sys.argv else b"N")
        if sock.recv(1) == b"G":
            print('{"installed":"2026.12.10-bbbbbbbb","changed":1}')
"#,
    );
    let install = |host: &mut ScratchHost| {
        host.start_daemon(true, Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb"));
        let mut fd = libc::pollfd { fd: ready.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: fd describes the live listener for this call.
        assert_eq!(unsafe { libc::poll(&mut fd, 1, host.remaining().as_millis() as i32) }, 1, "the helper never started");
        let (mut helper, _) = ready.accept().unwrap();
        helper.set_read_timeout(Some(host.remaining())).unwrap();
        let mut flag = [0];
        helper.read_exact(&mut flag).unwrap();
        assert_eq!(flag, *b"W", "the automatic install did not ask to wait for a route");
        helper
    };
    let mut helper = install(&mut host);
    let mut flag = [0];
    host.status();
    host.stop_daemon();
    assert_eq!(helper.read(&mut flag).expect("the helper outlived its daemon"), 0);

    // Even if the program was replaced, the old version still calls
    // for an install until the helper finishes copying the release.
    host.seed_desktop("2026.12.07-9951366e", None, true);
    let mut retry = install(&mut host);
    host.seed_desktop("2026.12.10-bbbbbbbb", Some("v2026.12.10.3"), true);
    retry.write_all(b"G").unwrap();
    host.wait_status("new daemon finished the install", |s| s.host_pieces.as_ref().is_some_and(|hp| hp.screens.sync == PieceSyncState::Current && hp.screens_isolate));
}

#[test]
fn dev_build_daemon_follows_nothing_and_downloads_nothing() {
    let mut host = ScratchHost::new("dev-build");
    host.seed_desktop("2026.12.07-9951366e", Some("v2026.12.07"), true);

    let invoked = host.dir.join("invoked.flag");
    let helper_script = format!(
        r#"#!/bin/sh
if [ "$1" = "screen" ] && [ "${{2:-}}" = "--protocol" ]; then
  printf '{{"protocol":1,"release":"v2026.12.10.3","capabilities":["screens-state"]}}\n'
  exit 0
fi
printf 'CALLED\n' > '{}'
exit 1
"#,
        invoked.display()
    );
    host.install_helper("dev", &helper_script);
    write_exec(&host.home.join(".local/share/olo/pool/olo-pool-host"), "#!/bin/sh\nif [ \"${1:-}\" = \"--release\" ]; then echo v2026.12.07; exit 0; fi\nexit 0\n");

    // Start with host sync enabled but NO release tag/version -> dev build.
    host.start_daemon(true, None, None);

    let st = host.wait_status("dev build host_pieces populated", |s| s.host_pieces.as_ref().is_some_and(|hp| hp.screens.installed));
    assert!(!st.is_release);
    assert_eq!(st.release_tag, None);
    let hp = st.host_pieces.as_ref().unwrap();
    assert!(!hp.is_release);
    assert!(hp.pending_updates.is_empty(), "dev build must not report release-mismatch pending updates: {:?}", hp.pending_updates);
    assert!(!invoked.exists(), "dev build daemon must never run screen install");
}

#[test]
fn missing_matching_helper_marks_needs_helper_even_when_older_helper_exists() {
    let mut host = ScratchHost::new("needs-helper");
    host.seed_project();
    host.seed_desktop("2026.12.07-9951366e", None, false);

    let invoked = host.dir.join("old-invoked.flag");
    let old_script = format!(
        r#"#!/bin/sh
if [ "$1" = "screen" ] && [ "${{2:-}}" = "--protocol" ]; then
  printf '{{"protocol":1,"release":"v2026.12.07","capabilities":[]}}\n'
  exit 0
fi
printf 'OLD\n' > '{}'
exit 1
"#,
        invoked.display()
    );
    host.install_helper("old", &old_script);

    host.start_daemon(true, Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb"));

    let st = host.wait_status("NeedsHelper reported", |s| {
        s.host_pieces.as_ref().is_some_and(|hp| hp.screens.sync == PieceSyncState::NeedsHelper)
    });
    let hp = st.host_pieces.as_ref().unwrap();
    assert_eq!(hp.helper.sync, PieceSyncState::NeedsHelper);
    assert!(hp.pending_updates.iter().any(|p| p.piece == "screens" && p.needs_app), "{:?}", hp.pending_updates);
    assert!(!invoked.exists(), "older helper must not be used for release v2026.12.10.3");

    let page = host.wait_activity("host update", |page| page.items.iter().any(|i| i.target == ActivityTarget::HostUpdate));
    let notices: Vec<_> = page.items.iter().filter(|i| i.target == ActivityTarget::HostUpdate).collect();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].kind, ActivityKind::WantsYou);
    assert!(notices[0].line.contains("connect once"), "{}", notices[0].line);
}

#[test]
fn held_while_screen_runs_then_completes_automatically_when_screen_stops() {
    let mut host = ScratchHost::new("held-then-stop");
    host.seed_project();
    host.seed_desktop("2026.12.07-9951366e", None, false);

    // Seed an active account screen record in `$XDG_RUNTIME_DIR/olo-screens/qa.json` whose
    // presence causes the stand-in helper to return exit 4 (`held: ["qa"]`).
    let qa_json = host.runtime.join("olo-screens/qa.json");
    std::fs::write(&qa_json, r#"{"name":"qa","pid":1,"width":1280,"height":800,"scale":1.0}"#).unwrap();

    let count_file = host.dir.join("install-count");
    let helper_script = format!(
        r#"#!/bin/sh
set -eu
if [ "$1" = "screen" ] && [ "${{2:-}}" = "--protocol" ]; then
  printf '{{"protocol":1,"release":"v2026.12.10.3","release_version":"2026.12.10-bbbbbbbb","capabilities":["screens-state"]}}\n'
  exit 0
fi
if [ "$1" = "screen" ] && [ "${{2:-}}" = "install" ]; then
  n=0
  if [ -f '{count}' ]; then n=$(cat '{count}'); fi
  n=$((n + 1))
  printf '%s\n' "$n" > '{count}'
  if [ -f '{qa}' ]; then
    printf '{{"installed":"2026.12.07-9951366e","changed":0,"held":["qa"]}}\n'
    exit 4
  fi
  desktop="$HOME/.local/share/olo/desktop"
  printf '#!/bin/sh\n# OLO_SCREENS_STATE\nexit 0\n' > "$desktop/bin/olo-screen"
  chmod 755 "$desktop/bin/olo-screen"
  printf '2026.12.10-bbbbbbbb\n' > "$desktop/share/olo/version"
  printf '{{"version":"2026.12.10-bbbbbbbb","tag":"v2026.12.10.3"}}\n' > "$desktop/share/olo/release.json"
  printf '{{"installed":"2026.12.10-bbbbbbbb","changed":1}}\n'
  exit 0
fi
exit 1
"#,
        count = count_file.display(),
        qa = qa_json.display(),
    );
    host.install_helper("match", &helper_script);

    host.start_daemon(true, Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb"));

    let st_held = host.wait_status("Held on qa", |s| {
        s.host_pieces.as_ref().is_some_and(|hp| matches!(&hp.screens.sync, PieceSyncState::Held { screens } if screens == &vec!["qa".to_owned()]))
    });
    let hp_held = st_held.host_pieces.as_ref().unwrap();
    assert!(hp_held.pending_updates.iter().any(|p| p.piece == "screens" && p.held_by == vec!["qa".to_owned()]));
    let page_held = host.wait_activity("held", |page| page.items.iter().any(|i| i.target == ActivityTarget::HostUpdate));
    assert!(page_held.items.iter().any(|i| i.target == ActivityTarget::HostUpdate && i.kind == ActivityKind::WantsYou && i.line.contains("qa")));

    // Stop the holding screen (inotify watches `$XDG_RUNTIME_DIR/olo-screens` -> wakes condvar with zero timers).
    std::fs::remove_file(&qa_json).unwrap();

    let st_done = host.wait_status("automatically completed after qa stopped", |s| {
        s.host_pieces.as_ref().is_some_and(|hp| hp.screens.sync == PieceSyncState::Current && hp.screens_isolate)
    });
    assert_eq!(st_done.host_pieces.as_ref().unwrap().screens.release.as_deref(), Some("v2026.12.10.3"));
    assert_eq!(std::fs::read_to_string(&count_file).unwrap().trim(), "2");
    let page_done = host.wait_activity("updated", |page| page.items.iter().any(|i| i.target == ActivityTarget::HostUpdate && i.kind == ActivityKind::Agent));
    assert!(page_done.items.iter().any(|i| i.target == ActivityTarget::HostUpdate && i.kind == ActivityKind::Agent && i.line.contains("Updated host to v2026.12.10.3")));
}

#[test]
fn failed_install_does_not_loop_until_operator_retries() {
    let mut host = ScratchHost::new("failed-no-loop");
    host.seed_project();
    host.seed_desktop("2026.12.07-9951366e", None, false);
    // Give the stale stand-in `olo-screen` a working `list` and `stop` for account screens so the
    // test can observe `"poke"` appearing as running and then stopping through `Request::ScreenList`.
    write_exec(
        &host.home.join(".local/share/olo/desktop/bin/olo-screen"),
        r#"#!/bin/sh
# legacy 2026.12.07 without isolation marker
set -eu
rt="${XDG_RUNTIME_DIR:-/tmp}/olo-screens"
case "${1:-}" in
  list)
    printf '['
    first=1
    if [ -d "$rt" ]; then
      for f in "$rt"/*.json; do
        [ -f "$f" ] || continue
        name=$(basename "$f" .json)
        pid=$(sed -n 's/.*"pid":[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$f" | head -n 1)
        if [ -n "${pid:-}" ] && kill -0 "$pid" 2>/dev/null; then
          [ "$first" -eq 1 ] || printf ','
          first=0
          printf '{"name":"%s","state":"running","width":1280,"height":800,"scale":1.0}' "$name"
        fi
      done
    fi
    printf ']\n'
    ;;
  stop)
    name="$2"
    desc="$rt/$name.json"
    if [ -f "$desc" ]; then
      pid=$(sed -n 's/.*"pid":[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$desc" | head -n 1)
      rm -f "$desc"
      if [ -n "${pid:-}" ]; then
        kill -TERM -- "-$pid" 2>/dev/null || kill -TERM "$pid" 2>/dev/null || true
      fi
    fi
    ;;
esac
"#,
    );

    let count_file = host.dir.join("fail-count");
    let allow_retry = host.dir.join("allow-retry");
    let spurious_file = host.dir.join("spurious-retry");
    let helper_script = format!(
        r#"#!/bin/sh
set -eu
if [ "$1" = "screen" ] && [ "${{2:-}}" = "--protocol" ]; then
  printf '{{"protocol":1,"release":"v2026.12.10.3","release_version":"2026.12.10-bbbbbbbb","capabilities":["screens-state"]}}\n'
  exit 0
fi
if [ "$1" = "screen" ] && [ "${{2:-}}" = "install" ]; then
  n=0
  if [ -f '{count}' ]; then n=$(cat '{count}'); fi
  n=$((n + 1))
  printf '%s\n' "$n" > '{count}'
  if [ "$n" -eq 1 ]; then
    printf '{{"error":"network down"}}\n'
    exit 1
  fi
  if [ ! -f '{allow}' ]; then
    printf 'spurious-%s\n' "$n" >> '{spurious}'
    printf '{{"error":"spurious retry before HostSyncRetry"}}\n'
    exit 1
  fi
  desktop="$HOME/.local/share/olo/desktop"
  printf '#!/bin/sh\n# OLO_SCREENS_STATE\nexit 0\n' > "$desktop/bin/olo-screen"
  chmod 755 "$desktop/bin/olo-screen"
  printf '2026.12.10-bbbbbbbb\n' > "$desktop/share/olo/version"
  printf '{{"version":"2026.12.10-bbbbbbbb","tag":"v2026.12.10.3"}}\n' > "$desktop/share/olo/release.json"
  printf '{{"installed":"2026.12.10-bbbbbbbb","changed":1}}\n'
  exit 0
fi
exit 1
"#,
        count = count_file.display(),
        allow = allow_retry.display(),
        spurious = spurious_file.display(),
    );
    host.install_helper("match", &helper_script);

    host.start_daemon(true, Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb"));

    host.wait_status("Failed state recorded", |s| {
        s.host_pieces.as_ref().is_some_and(|hp| matches!(&hp.screens.sync, PieceSyncState::Failed { reason } if reason == "network down"))
    });
    assert_eq!(std::fs::read_to_string(&count_file).unwrap().trim(), "1");

    // Start and stop real harmless sessions (`poke-1`, `poke-2`) and wait until `ScreenList`
    // observes each running and then stopped through `Request::ScreenStop` (which synchronously
    // invokes `notify_screen_stopped()` inside the daemon). Two cycles also ensure any buggy
    // background worker woken by `poke-1`'s stop has already invoked the helper before we
    // assert and before `allow_retry` is created.
    let session_bin = host.dir.join("olo-session");
    std::os::unix::fs::symlink("/bin/sleep", &session_bin).unwrap();
    for (idx, poke_name) in ["poke-1", "poke-2"].iter().enumerate() {
        let _poke_sess = FakeSession::spawn(&session_bin, &host.runtime, poke_name);
        let poke_json = host.runtime.join(format!("olo-screens/{poke_name}.json"));
        std::fs::write(
            &poke_json,
            serde_json::to_vec(&serde_json::json!({
                "name": poke_name,
                "wayland_display": format!("wayland-{poke_name}"),
                "olo_socket": host.runtime.join(format!("{poke_name}.sock")),
                "pid": _poke_sess.pid(),
                "width": 1280,
                "height": 800,
                "scale": 1.0,
                "sound": false,
                "started": 1_796_900_005u64 + idx as u64,
            }))
            .unwrap(),
        )
        .unwrap();
        host.wait_screens("poke shown running in ScreenList", |screens| screens.iter().any(|s| s.screen_id == *poke_name && s.running));

        let stopped = host.ask(Request::ScreenStop { screen_id: (*poke_name).into() }).expect("daemon answers ScreenStop");
        assert!(stopped.ok, "ScreenStop {poke_name} failed: {:?}", stopped.error);
        host.wait_screens("poke gone from ScreenList after stop", |screens| !screens.iter().any(|s| s.screen_id == *poke_name && s.running));
    }

    // A Failed install must still NOT have auto-retried on screen stop.
    let st_after_stop = host.status();
    let _ = host.activity_items();
    assert!(
        matches!(st_after_stop.host_pieces.as_ref().map(|hp| &hp.screens.sync), Some(PieceSyncState::Failed { reason }) if reason == "network down"),
        "Failed state must remain until operator retries: {:?}",
        st_after_stop.host_pieces
    );
    assert!(!spurious_file.exists(), "Failed install spuriously retried before HostSyncRetry: {:?}", std::fs::read_to_string(&spurious_file));
    assert_eq!(std::fs::read_to_string(&count_file).unwrap().trim(), "1", "Failed install must never auto-retry on screen stop");

    // Explicit operator retry succeeds once allowed.
    std::fs::write(&allow_retry, "ok\n").unwrap();
    let retry = host.ask(Request::HostSyncRetry).expect("daemon answers HostSyncRetry");
    assert!(retry.ok, "HostSyncRetry failed: {:?}", retry.error);
    host.wait_status("HostSyncRetry completed install", |s| {
        s.host_pieces.as_ref().is_some_and(|hp| hp.screens.sync == PieceSyncState::Current && hp.screens_isolate)
    });
    assert!(!spurious_file.exists(), "spurious retry occurred before HostSyncRetry");
    assert_eq!(std::fs::read_to_string(&count_file).unwrap().trim(), "2");
}

#[test]
fn token_pool_behind_reports_from_to_in_status_and_pending_updates() {
    let mut host = ScratchHost::new("pool-behind");
    write_exec(
        &host.home.join(".local/share/olo/pool/olo-pool-host"),
        "#!/bin/sh\nif [ \"${1:-}\" = \"--release\" ]; then echo v2026.12.07; exit 0; fi\nexit 0\n",
    );

    host.start_daemon(true, Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb"));

    let st = host.wait_status("Token Pool behind reported", |s| {
        s.host_pieces.as_ref().is_some_and(|hp| hp.pool.installed && matches!(hp.pool.sync, PieceSyncState::Pending { .. }))
    });
    let hp = st.host_pieces.as_ref().unwrap();
    assert_eq!(hp.pool.release.as_deref(), Some("v2026.12.07"));
    assert_eq!(hp.pool.target_release.as_deref(), Some("v2026.12.10.3"));
    let p = hp.pending_updates.iter().find(|u| u.piece == "pool").expect("pool pending update missing");
    assert_eq!(p.from.as_deref(), Some("v2026.12.07"));
    assert_eq!(p.to.as_deref(), Some("v2026.12.10.3"));
    assert!(p.needs_app);
}
