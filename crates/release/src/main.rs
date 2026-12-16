//! olo-release: Olo's releases on GitHub, for an installed Olo's session
//! (crates/session's upgrade.rs asks it, now and then and when the person
//! chooses a release in Deskbar). It changes nothing but what it's asked
//! to install.
//!
//! ```text
//! olo-release latest --prefix PREFIX [--repo OWNER/NAME]
//!     the newest release, and whether it's newer than what PREFIX (~/.local)
//!     has, as JSON
//! olo-release list --prefix PREFIX [--repo OWNER/NAME]
//!     Olo's releases, the newest first, and which is installed, as JSON
//!     ({"releases": [{"tag", "title", "version", "published", "summary", "installed"}],
//!     "installed": VERSION})
//! olo-release install --prefix PREFIX [--repo OWNER/NAME] [--retire NAME]… [--without PART]… [--from ARCHIVE | --tag TAG]
//!     the newest release (or the one tagged TAG, an older one too; or
//!     ARCHIVE, a file or a URL, its .sha256 beside it; without the
//!     parts whose files' names begin PART: `olo-wallpapers-`) downloaded,
//!     checked, unpacked and put in place under PREFIX: one
//!     JSON object a line as it goes ({"doing": "downloading", "fraction":
//!     0.42}), then what it installed ({"installed": [programs], "version"})
//!     or why not ({"error"})
//! ```
//!
//! `OLO_RELEASES` is GitHub's API for the repository to ask instead (a
//! test's own server).

use std::{
    io::Write as _,
    path::PathBuf,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

use serde_json::json;

const USAGE: &str = "olo-release latest --prefix PREFIX [--repo OWNER/NAME]
olo-release list --prefix PREFIX [--repo OWNER/NAME]
olo-release install --prefix PREFIX [--repo OWNER/NAME] [--retire NAME]... [--without PART]... [--from ARCHIVE | --tag TAG]";

fn option(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
}

/// One line of what it says, at once (the session reads it as it comes).
fn say(v: serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn main() {
    olo_crash::install();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(prefix) = option(&args, "--prefix").map(PathBuf::from) else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let mut repo = option(&args, "--repo");
    if matches!(args.first().map(String::as_str), Some("latest" | "list")) && prefix.join("share/olo").is_dir() {
        use olo_protocol::updates::{self, Source, UpdateSettings};
        let bin = prefix.join("bin");
        let policy = updates::sources(&bin, true);
        let state = policy.resolve(&bin, &UpdateSettings::path(), true);
        // Validating a proposed fork is separate from checking the current
        // source. A late request for an earlier selection must stop here.
        let checking = args[0] == "latest" && repo.is_some() && args.iter().any(|s| s == "--check-source");
        let selected = state.selected.as_ref().and_then(Source::repository);
        let follows = selected.is_some_and(|name| repo.as_ref().is_none_or(|r| name.eq_ignore_ascii_case(r)));
        if !state.repositories || !(checking || follows) {
            say(json!({"error":"Choose a repository in About Olo before checking releases."}));
            std::process::exit(1);
        }
        if repo.is_none() {
            repo = selected.map(str::to_owned);
        }
    }
    let result = match args.first().map(String::as_str) {
        Some("latest") => latest(&prefix, repo.as_deref()),
        Some("list") => list(&prefix, repo.as_deref()),
        Some("install") => install(&prefix, repo.as_deref(), &args),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(e) = result {
        say(json!({ "error": e }));
        std::process::exit(1);
    }
}

/// `latest`: the newest release, and whether to offer it.
fn latest(prefix: &std::path::Path, repo: Option<&str>) -> Result<(), String> {
    let r = olo_release::latest_repo(repo)?;
    let installed = olo_release::installed_in(prefix);
    say(json!({
        "version": r.version,
        "tag": r.tag,
        "checksum": r.checksum(),
        "title": r.title,
        "summary": r.summary,
        "repo": r.repo,
        "published": r.published,
        "committed": r.committed,
        "made": r.made(),
        "newer": olo_release::is_newer(&r, &installed),
        "download_bytes": r.download_bytes(&installed),
    }));
    Ok(())
}

/// `list`: the releases, and which is installed (About Olo's other
/// releases).
fn list(prefix: &std::path::Path, repo: Option<&str>) -> Result<(), String> {
    let all = olo_release::list_repo(repo)?;
    let installed = olo_release::installed_in(prefix);
    let releases: Vec<serde_json::Value> = all
        .iter()
        .map(|r| {
            json!({
                "tag": r.tag,
                "title": r.title,
                "version": r.version,
                "published": r.published,
                "summary": r.summary,
                "installed": installed.version.as_deref() == Some(r.version.as_str())
                    && installed.repo.as_deref().is_some_and(|name| name.eq_ignore_ascii_case(repo.unwrap_or(olo_release::REPO))),
            })
        })
        .collect();
    say(json!({ "releases": releases, "installed": installed.version }));
    Ok(())
}

/// Says how far it has got, at most every quarter of a second (and each
/// step's start and end).
struct Progress {
    doing: &'static str,
    last: Option<Instant>,
}

impl Progress {
    fn tell(&mut self, doing: &'static str, done: u64, total: u64) {
        let now = Instant::now();
        let fresh = self.doing != doing;
        if !fresh && done < total && self.last.is_some_and(|t| now.duration_since(t) < Duration::from_millis(250)) {
            return;
        }
        self.doing = doing;
        self.last = Some(now);
        let fraction = if total > 0 { (done as f64 / total as f64).min(1.0) } else { 0.0 };
        say(json!({ "doing": doing, "fraction": (fraction * 1000.0).round() / 1000.0 }));
    }
}

/// `install`: the release fetched, checked, unpacked and put in place
/// (`olo_release::install_repo`), said as it goes.
fn install(prefix: &std::path::Path, repo: Option<&str>, args: &[String]) -> Result<(), String> {
    let ask = olo_release::Install {
        from: option(args, "--from"),
        tag: option(args, "--tag"),
        retire: args.windows(2).filter(|p| p[0] == "--retire").map(|p| p[1].clone()).collect(),
        // (A host's screens: `--without olo-wallpapers-`.)
        without: args.windows(2).filter(|p| p[0] == "--without").map(|p| p[1].clone()).collect(),
    };
    let mut p = Progress { doing: "", last: None };
    let version = option(args, "--expect-version");
    let checksum = option(args, "--expect-checksum");
    let (changed, version) = olo_release::install_checked(
        prefix,
        repo,
        &ask,
        &olo_release::cache_dir(),
        &AtomicBool::new(false),
        &mut |doing, done, all| p.tell(doing, done, all),
        version.as_deref().map(|v| (v, checksum.as_deref())),
    )?;
    say(json!({ "installed": changed, "version": version }));
    Ok(())
}
