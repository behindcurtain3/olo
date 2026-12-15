//! Drive the built Tracker on a private desktop: its Quit paths stay the
//! desktop's, before and after an upgrade, when it took the desktop by a
//! forwarded launch.

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

/// Stops the private session even when the outer driver killed the Python
/// test before its own finally ran, with a bounded wait and a check that
/// the session and everything carrying its desktop id are gone. It never
/// looks a process up by a saved numeric PID.
fn cleanup_private(dir: &Path, target: &Path) -> Result<(), String> {
    const DESKTOP_KEY: &str = "OLO_TEST_DESKTOP_ID";
    let env_path = dir.join("desks/q/env.json");
    let desktop_id =
        std::fs::read_to_string(&env_path).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|v| v.get(DESKTOP_KEY).and_then(|s| s.as_str()).map(str::to_owned));
    let tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/dev/tsession");
    let mut stop = Command::new("/usr/bin/python3")
        .args(["-I", tool.to_str().unwrap_or_default(), "stop", "q"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir.join("home"))
        .env("TMPDIR", dir)
        .env("TSESSION_DIR", dir)
        .env("CARGO_TARGET_DIR", target)
        .spawn()
        .map_err(|e| format!("couldn't run tsession stop: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = stop.try_wait().map_err(|e| format!("waiting for tsession stop: {e}"))? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = stop.kill();
            let _ = stop.wait();
            return Err("tsession stop didn't finish within 20 s".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if !status.success() {
        return Err(format!("tsession stop exited with {status}"));
    }
    if env_path.exists() {
        return Err("tsession stop left the session record".into());
    }
    if let Some(id) = desktop_id {
        let needle = format!("{DESKTOP_KEY}={id}");
        for entry in std::fs::read_dir("/proc").map_err(|e| format!("reading /proc: {e}"))? {
            let Ok(entry) = entry else { continue };
            if !entry.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(environ) = std::fs::read(entry.path().join("environ")) else { continue };
            if environ.split(|&b| b == 0).any(|kv| kv == needle.as_bytes()) {
                return Err(format!("a process {} still carries the stopped session's desktop id", entry.file_name().to_string_lossy()));
            }
        }
    }
    Ok(())
}

/// Cleanup ignores any stale numeric pid a driver may have left: with a
/// stand-in process's pid recorded where a old tracker.pid file used to
/// be (the driver might have reaped its child and the pid been reused),
/// stopping an empty private session leaves that unrelated stand-in
/// alive.
#[test]
fn cleanup_never_signals_a_saved_numeric_pid() {
    let scratch = test_dir::new("tr-cleanup-standin");
    let dir = scratch.path();
    let mut stand_in = Command::new("sleep").arg("30").spawn().unwrap();
    std::fs::write(dir.join("tracker.pid"), stand_in.id().to_string()).unwrap();
    let cleaned = cleanup_private(dir, dir);
    assert_eq!(stand_in.try_wait().unwrap(), None, "cleanup signalled a process by a stale numeric pid");
    let _ = stand_in.kill();
    let _ = stand_in.wait();
    assert_eq!(cleaned, Ok(()), "cleanup of an empty private directory failed");
}

/// The script's stop_session re-raises a failed session stop when the test
/// passed, and only logs it when it would mask an existing failure.
#[test]
fn session_stop_failure_is_not_swallowed_when_the_test_passed() {
    let scratch = test_dir::new("tr-stop-fail-");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/desktop_quit.py");
    let code = r#"
import importlib.util, sys
spec = importlib.util.spec_from_file_location("dq", sys.argv[1])
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)
def boom(*a, **k):
    raise RuntimeError("stop failed")
m.session = boom
try:
    m.stop_session(False)
except RuntimeError:
    pass
else:
    raise SystemExit("failed session stop was swallowed when the test passed")
m.stop_session(True)
"#;
    let mut child = Command::new("/usr/bin/python3")
        .args(["-I", "-B", "-c", code, script.to_str().unwrap_or_default(), "dummy"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("TMPDIR", scratch.path())
        .env("TSESSION_DIR", scratch.path())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the Python stop-session stand-in did not finish within 20 s");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "stop_session swallowed a failed stop when the test passed");
}

#[path = "../../../tools/dev/test_dir.rs"]
mod test_dir;

#[test]
#[ignore = "live: Tracker's desktop Quit paths on a private desktop, before and after an upgrade"]
fn desktop_quit_paths_before_and_after_upgrade() {
    let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target")));
    for name in ["olo-app-server", "olo-session", "olo-bus"] {
        assert!(target.join("debug").join(name).is_file(), "missing {name}, run jato build -p app_server -p olo-session -p olo-bus");
    }
    let scratch = test_dir::new("tr-desktop-quit");
    let dir = scratch.path();
    let mut child = Command::new("/usr/bin/python3")
        .args(["-I", "tests/desktop_quit.py", env!("CARGO_BIN_EXE_olo-tracker")])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir.join("home"))
        .env("TMPDIR", dir)
        .env("TSESSION_DIR", dir)
        .env("CARGO_TARGET_DIR", &target)
        .env("DBUS_SYSTEM_BUS_ADDRESS", format!("unix:path={}/no-bus", dir.display()))
        .env("PULSE_SERVER", format!("unix:{}/no-sound", dir.display()))
        .env("OLO_POOL_PORT", "0")
        .env("OLO_POOL_PROXY_PORT", "0")
        .env("OLO_REALTIME", "0")
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(75);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let cleaned = cleanup_private(dir, &target);
            panic!("Tracker's desktop Quit test did not finish within the hang guard (cleanup: {cleaned:?})");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if !status.success() {
        let cleaned = cleanup_private(dir, &target);
        assert!(status.success(), "Tracker's desktop Quit test on a private desktop exited with {status} (cleanup: {cleaned:?})");
    }
    assert!(status.success(), "Tracker's desktop Quit test on a private desktop exited with {status}");
}
