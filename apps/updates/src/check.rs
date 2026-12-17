//! The check in the background (`olo-updates --check`): what's waiting,
//! told in a notification. Olo's session starts it an hour apart
//! (`olo_session::os_updates`); it looks only where its last look is 12
//! hours old, so a computer that's on all day looks twice, and one
//! started again doesn't look again at once. On Arch it fetches the lists
//! into Olo's own copy, as Check Now does (never pacman's own: no partial
//! upgrade); on Fedora it asks dnf's daemon, which fetches what has
//! expired. A notification only where what's waiting is new since the
//! last one ("12 updates are waiting"); its click opens OS Updates.
//! Nothing waiting, or nothing new, says nothing. A look that failed
//! (offline, a mirror down) is tried again at the next hour.

use std::{
    process::ExitCode,
    time::{Duration, SystemTime},
};

use olo_kit::notify::{Note, Notifier};
use serde::{Deserialize, Serialize};

use crate::arch;

/// How long a look is good for.
const EVERY: Duration = Duration::from_secs(12 * 3600);

/// What's kept between looks.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    /// When it last looked (seconds since the epoch).
    looked: u64,
    /// What the last notification was of: each update, `name version`.
    told: Vec<String>,
}

fn kept_path() -> std::path::PathBuf {
    olo_xdg::state_dir().join("os-updates-check.json")
}

fn now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// `olo-updates --check`.
pub fn run() -> ExitCode {
    if !olo_system::packages::automatic_checks() || (!arch::active() && !crate::debian::active() && !olo_system::dnf::real()) {
        return ExitCode::SUCCESS;
    }
    let path = kept_path();
    let mut kept: Kept = olo_kit::store::load(&path).unwrap_or_default();
    if now().saturating_sub(kept.looked) < EVERY.as_secs() {
        return ExitCode::SUCCESS;
    }
    let waiting = if arch::active() {
        arch::waiting()
    } else if crate::debian::active() {
        crate::debian::waiting()
    } else {
        crate::load(false, &mut |_, _| {}).map(|l| l.updates)
    };
    let updates = match waiting {
        Ok(u) => u,
        Err(e) => {
            tracing::info!("os updates: couldn't look: {e}");
            return ExitCode::FAILURE;
        }
    };
    let looked = now();
    let version = if crate::debian::active() { crate::debian::version } else { arch::version };
    let mut what: Vec<String> = updates.updates.iter().map(|u| format!("{} {}", u.new.name, version(&u.new))).collect();
    what.sort();
    what.dedup();
    let security = updates.updates.iter().filter(|u| u.kind(&updates.advisories) == "security").count();
    // (Nothing new since the last notification: what's still waiting of
    // it, kept, so an update installed meanwhile isn't told again.)
    if what.iter().all(|w| kept.told.contains(w)) {
        kept.told = what;
        kept.looked = looked;
        keep(&path, &kept);
        return ExitCode::SUCCESS;
    }
    // The person may have turned checks off during the download.
    if !olo_system::packages::automatic_checks() {
        return ExitCode::SUCCESS;
    }
    let notes = Notifier::with_events("OS Updates", "olo-updates", |_| {});
    let mut note = Note::new(olo_kit::words::count(what.len() as u64, "1 update is waiting", "{n} updates are waiting"))
        .body(if security > 0 {
            olo_kit::words::count(security as u64, "1 of them fixes a security problem. Open OS Updates to review them.", "{n} of them fix security problems. Open OS Updates to review them.")
        } else {
            olo_kit::words::tr("Open OS Updates to review them.").to_owned()
        })
        .shows(["--show", "updates"]);
    if security > 0 {
        note = note.kind(olo_kit::notify::NoteKind::Important);
    }
    notes.show(None, note);
    // (Not delivered, with no notification server yet: looked at again
    // the next hour.)
    if !notes.sync(Duration::from_secs(5)) {
        tracing::info!("os updates: the notification wasn't delivered");
        return ExitCode::FAILURE;
    }
    kept.told = what;
    kept.looked = looked;
    keep(&path, &kept);
    ExitCode::SUCCESS
}

/// What's kept, written before the check exits. The store writes on a
/// thread of its own, and only an app that quits through the kit waits
/// for it: `--check` returned from `main` first, so nothing was written,
/// and every hourly run looked again and told the same updates again.
fn keep(path: &std::path::Path, kept: &Kept) {
    olo_kit::store::save(path, kept);
    olo_kit::store::flush();
}
