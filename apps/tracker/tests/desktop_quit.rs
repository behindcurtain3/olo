//! Drive the built Tracker on a private desktop: its Quit paths stay the
//! desktop's, before and after an upgrade, when it took the desktop by a
//! forwarded launch.

use std::{
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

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
        .env("CARGO_TARGET_DIR", target)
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
            panic!("Tracker's desktop Quit test did not finish within the hang guard");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "Tracker's desktop Quit test on a private desktop exited with {status}");
}
