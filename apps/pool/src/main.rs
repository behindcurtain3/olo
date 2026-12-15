//! olo-pool (Token Pool): several Claude and ChatGPT subscriptions
//! shared by Claude Code and Codex on this computer. A gateway on
//! loopback (`olo_token_pool::gateway`) takes the clients' requests
//! and sends each with whichever account's quota resets soonest, so less
//! of it goes unused; a sign-in the provider refuses is refreshed, an
//! account out of quota waits for its reset while the next serves.
//!
//! The session runs it in the background (`--service`); the window shows
//! each account's quota, usage and state, live, and adds accounts (the
//! sign-in `claude` or `codex` has on this computer), the pool's activity
//! over time, and its service: how it stands, its switch (off: every
//! client passed through on its own sign-in) and its restart, which
//! clients use it and what of theirs is running, with Codex's service
//! and its Restart. Sign-ins are kept sealed in `pool.vault`. `--status`
//! (`--json`) tells agents the same, without the sign-ins; `--clients`
//! (`--json`), `--restart-codex-service`, `--on`, `--off` and `--restart`
//! are the window's commands for agents. The pool is this computer's
//! alone: a Rex host has one of its own (`olo-pool-host`), shown and
//! managed in Olo Rex Client, which is also what moves accounts to it
//! (Sync from Desktop, over this pool's socket: `olo_token_pool::host`). A client turned off is paused, still pointed at the proxy,
//! which passes its requests through (`--put-back` takes it off). A new
//! olo-pool installed takes over at once in a copy of its own, while this
//! one finishes what it has under way (`ui::hand_over`,
//! `olo_token_pool::drain`), and the pid olo-session follows stays as
//! the keeper (`keeper`).

use std::{
    io::{Read, Write},
    time::Duration,
};

use olo_kit::instance;
use olo_pool_ui::{APP_ID, aggregate, clock_in, span, tokens, ui};
use olo_token_pool::{
    clients, codex_daemon,
    gateway::{self, Shared},
    model::{Provider, now},
    running,
};
use serde_json::Value;

// ---- the command line -------------------------------------------------

const USAGE: &str =
    "usage: olo-pool [--tab accounts|activity|service | --service | --status [--json] | --clients [--json] | --capture | --restart-codex-service | --on | --off | --restart | --put-back claude|codex]
  (none)            open Token Pool (starting the gateway if it isn't running)
  --tab TAB         open Token Pool directly to accounts, activity, or service
  --service         run the gateway in the background (the session does)
  --status [--json] the pool's accounts, quota and state (no sign-ins), and
                    each minute's requests by client over the last day
  --clients [--json]
                    the Claude Code and Codex running, where each one's
                    connections go, and Codex's service (its daemon)
  --capture         capture again what Claude Code and Codex send for each
                    account (the pool's own requests are made as they are;
                    done by itself when any changes)
  --restart-codex-service
                    restart Codex's service onto its settings now (a turn
                    going on ends; Codex's windows reconnect)
  --off, --on       turn the pool off (every client's requests passed
                    through on its own sign-in, from its next one; nothing
                    is restarted) or on again
  --restart         start the pool's service again, in a copy of its own
                    that takes over at once while this one finishes what it
                    has under way
  --put-back claude|codex
                    take the client off the pool's proxy altogether, its
                    settings as before the pool (turned off in Token Pool,
                    it only passes through, needing no restart)";

/// One asking of the running pool over its socket (`host::desktop_socket`),
/// said as its command's result: `--on`, `--off`, `--restart`.
fn ask_pool(ask: &olo_token_pool::host::Ask, done: &str) -> std::process::ExitCode {
    use std::os::unix::net::UnixStream;
    let asked = (|| -> Result<Value, String> {
        let mut s = UnixStream::connect(olo_token_pool::host::desktop_socket()).map_err(|_| "Token Pool isn’t running.".to_owned())?;
        s.write_all(format!("{}\n", serde_json::to_string(ask).map_err(|e| e.to_string())?).as_bytes()).map_err(|e| e.to_string())?;
        let said = olo_token_pool::host::read_said(&s, Duration::from_secs(30))?;
        serde_json::from_str(&said).map_err(|_| "Token Pool answered in a way this version doesn’t understand.".to_owned())
    })();
    match asked {
        Ok(v) if v["error"].is_string() => {
            eprintln!("olo-pool: {}", v["error"].as_str().unwrap_or_default());
            std::process::ExitCode::FAILURE
        }
        Ok(_) => {
            println!("{done}");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("olo-pool: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// Ask the running gateway to capture every account's client again.
fn capture_now(port: u16) -> std::process::ExitCode {
    let asked = (|| -> Result<bool, String> {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).map_err(|_| "Token Pool isn’t running.".to_owned())?;
        s.set_read_timeout(Some(Duration::from_secs(5))).ok();
        write!(s, "POST /pool/capture HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        s.read_to_end(&mut out).map_err(|e| e.to_string())?;
        Ok(out.starts_with(b"HTTP/1.1 202"))
    })();
    match asked {
        Ok(true) => {
            println!("Capturing Claude Code, Codex and Antigravity for each account, one at a time (`olo-pool --status --json` shows which).");
            std::process::ExitCode::SUCCESS
        }
        Ok(false) => {
            eprintln!("olo-pool: the running Token Pool is older: upgrade it first.");
            std::process::ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("olo-pool: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// The running gateway's status, over loopback.
fn fetch_status(port: u16) -> Result<Value, String> {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).map_err(|_| "Token Pool isn’t running.".to_owned())?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    write!(s, "GET /pool/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    s.read_to_end(&mut out).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out);
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    serde_json::from_str(body).map_err(|_| "Token Pool answered in a way this version doesn’t understand.".to_owned())
}

/// A separate sign-in of Antigravity's still in play from a build that
/// served it (one in flight across an upgrade, or one left behind): given
/// up as a cancelled sign-in is, its folder removed. A sign-in of the
/// pool's own is left to the copy following it.
fn retire_sign_ins() {
    let root = olo_token_pool::import::separate_root();
    let Ok(entries) = std::fs::read_dir(&root) else { return };
    for e in entries {
        let Ok(e) = e else { continue };
        let dir = e.path();
        if !olo_token_pool::import::is_separate_beneath(&dir, &root) {
            continue;
        }
        let Some(p) = olo_token_pool::signin::sign_in_provider(&dir) else { continue };
        if p.is_served() {
            continue;
        }
        if let Err(why) = olo_token_pool::signin::retire(&dir) {
            tracing::warn!("pool: {why}");
        }
    }
}

fn status(port: u16, as_json: bool) -> std::process::ExitCode {
    let v = match fetch_status(port) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("olo-pool: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    if as_json {
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        return std::process::ExitCode::SUCCESS;
    }
    if let Some(e) = v["error"].as_str() {
        println!("! {e}");
    }
    let t = now();
    let accounts = v["accounts"].as_array().cloned().unwrap_or_default();
    if accounts.is_empty() {
        println!("No accounts in the pool.");
    }
    // (Said as the window's cards say it, "Usage credits: last resort" or
    // "never", the person's Never Use Usage Credits: Astra's review,
    // 2026-11-28, #26.)
    let credits_are = if v["never_credits"] == true { "never" } else { "last resort" };
    for a in accounts {
        let state = if let Some(why) = a["signed_out"].as_str() {
            format!("signed out ({why})")
        } else if a["enabled"] == false {
            "paused".into()
        } else if let Some(u) = a["blocked_until"].as_i64() {
            // (Answered from usage credits by its provider: the last
            // the pool turns to, or never.)
            if a["paid_until"].as_i64().is_some() { format!("out of quota until {}, usage credits: {credits_are}", clock_in(u, true)) } else { format!("out of quota until {}", clock_in(u, true)) }
        } else {
            "ready".into()
        };
        let credits: u64 = a["reset_credits"].as_array().into_iter().flatten().filter_map(|c| c["remaining"].as_u64()).sum();
        let state = if credits > 0 { format!("{state}, {credits} reset credit{}", if credits == 1 { "" } else { "s" }) } else { state };
        println!("{} [{}] {}", a["name"].as_str().unwrap_or(""), a["provider"].as_str().unwrap_or(""), state);
        for w in a["windows"].as_array().into_iter().flatten() {
            let reset = w["resets_at"].as_i64().filter(|&r| r > t).map(|r| format!(", resets {} ({})", clock_in(r, true), span(r - t))).unwrap_or_default();
            println!("  {}: {:.0}% used{reset}", w["label"].as_str().unwrap_or(""), w["used"].as_f64().unwrap_or(0.0));
        }
        let d = &a["today"];
        println!(
            "  today: {} request{}, {} in, {} out",
            d["requests"].as_u64().unwrap_or(0),
            if d["requests"] == 1 { "" } else { "s" },
            tokens(d["input_tokens"].as_u64().unwrap_or(0)),
            tokens(d["output_tokens"].as_u64().unwrap_or(0))
        );
    }
    std::process::ExitCode::SUCCESS
}

/// What's running of the clients', as the Clients window shows it.
fn clients_now(as_json: bool) -> std::process::ExitCode {
    let port = olo_token_pool::intercept::port();
    let r = running::scan(port);
    if as_json {
        println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default());
        return std::process::ExitCode::SUCCESS;
    }
    let t = now();
    match &r.daemon {
        Some(d) => {
            let version = d.version.as_deref().unwrap_or("?");
            let state = if d.stale { "started before the pool’s settings last changed".to_owned() } else { d.connections.describe(Provider::Codex) };
            println!("Codex’s service: Codex {version}, pid {}, since {} ({}): {state}", d.pid, clock_in(d.started, true), span(t - d.started));
            match &d.threads {
                Ok(threads) => {
                    for th in threads {
                        let state = match (th.working, th.waiting) {
                            (true, true) => "waiting for you",
                            (true, false) => "working",
                            _ => "idle",
                        };
                        println!("  {} {state}{}: {}", th.id, th.cwd.as_deref().map(|c| format!(" in {}", c.display())).unwrap_or_default(), th.title);
                    }
                }
                Err(e) => println!("  its conversations: it didn’t say ({e})"),
            }
        }
        None => println!("Codex’s service: not running"),
    }
    for (prov, list) in [(Provider::Claude, &r.claude), (Provider::Codex, &r.codex)] {
        println!("{} ({}):", prov.client(), list.len());
        for p in list {
            let place = p.cwd.as_deref().map(|c| c.display().to_string()).unwrap_or_default();
            println!("  pid {} in {place}, since {} ({}): {}", p.pid, clock_in(p.started, true), span(t - p.started), p.connections.describe(prov));
        }
    }
    std::process::ExitCode::SUCCESS
}

/// What stays of the olo-pool olo-session started, once an upgrade has
/// handed over to a copy of the new version (`ui::hand_over`), or once it
/// found another copy serving the port as it started (`main`): its pid,
/// which olo-session follows. It follows the copies that serve: its
/// children running olo-pool (as a subreaper, a later copy is given to it
/// as the one before goes) and whichever olo-pool holds the gateway's
/// listening socket (`drain::serving`: a copy that isn't its own, one the
/// session's copy before it left behind), each on a pidfd. It passes
/// olo-session's signals on to them and ends once none is left, with how
/// the last of its own ended (so olo-session starts it again as before if
/// it crashes). An upgrade makes it the new version's keeper (in place:
/// olo-session never sees an old program). Nothing else: about 8 MB
/// resident, asleep in poll.
fn keeper() -> std::process::ExitCode {
    // (Its pid waited for the copy before it handed over: not any more.)
    olo_kit::restore::mark_waiting(false);
    let port = gateway::port();
    // SAFETY: prctl, sigprocmask, signalfd, pidfd_open, poll and read with
    // valid arguments; waitpid on our own children; kill on the copies
    // we follow, which are ours (the same user's olo-pool).
    unsafe {
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [libc::SIGCHLD, libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGURG] {
            libc::sigaddset(&mut set, s);
        }
        libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        let signals = libc::signalfd(-1, &set, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK);
        // Our children running olo-pool (others given to us, a client's
        // daemon, are only reaped).
        let children = || -> Vec<i32> {
            let me = std::process::id();
            let list = std::fs::read_to_string(format!("/proc/{me}/task/{me}/children")).unwrap_or_default();
            list.split_whitespace().filter_map(|p| p.parse::<i32>().ok()).filter(|&p| olo_system::listening::program(std::path::Path::new("/"), p).as_deref() == Some("olo-pool")).collect()
        };
        let mut last = 0;
        loop {
            // Each child that ended, reaped; the last one's way of ending kept.
            loop {
                let mut status = 0;
                let pid = libc::waitpid(-1, &mut status, libc::WNOHANG);
                if pid <= 0 {
                    break;
                }
                last = status;
            }
            let mut follow = children();
            for p in olo_token_pool::drain::serving(port) {
                if !follow.contains(&p) {
                    follow.push(p);
                }
            }
            if follow.is_empty() {
                break;
            }
            // Asleep till a signal comes or one of them ends.
            let pidfds: Vec<i32> = follow.iter().map(|&p| libc::syscall(libc::SYS_pidfd_open, p, 0) as i32).filter(|&fd| fd >= 0).collect();
            let mut polled: Vec<libc::pollfd> = std::iter::once(signals).chain(pidfds.iter().copied()).filter(|&fd| fd >= 0).map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }).collect();
            while libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, -1) < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {}
            for fd in pidfds {
                libc::close(fd);
            }
            loop {
                let mut info: libc::signalfd_siginfo = std::mem::zeroed();
                let size = std::mem::size_of::<libc::signalfd_siginfo>();
                if signals < 0 || libc::read(signals, (&raw mut info).cast(), size) != size as isize {
                    break;
                }
                match info.ssi_signo as i32 {
                    libc::SIGURG => {
                        // A new version installed: its keeper, in place (the
                        // mask, and what's pending, carry across).
                        let e = become_keeper();
                        eprintln!("olo-pool: the keeper couldn’t become the new version: {e}");
                    }
                    s @ (libc::SIGTERM | libc::SIGINT | libc::SIGHUP) => {
                        for &p in &follow {
                            libc::kill(p, s);
                        }
                    }
                    _ => {}
                }
            }
        }
        if libc::WIFEXITED(last) {
            std::process::ExitCode::from(libc::WEXITSTATUS(last) as u8)
        } else if libc::WIFSIGNALED(last) {
            std::process::ExitCode::from((128 + libc::WTERMSIG(last)) as u8)
        } else {
            std::process::ExitCode::SUCCESS
        }
    }
}

/// Become the keeper (`keeper`), as a program of its own (its environment
/// says so, for Olo Doctor to know it by); returns only if it couldn't.
fn become_keeper() -> std::io::Error {
    let exe = match std::env::current_exe() {
        Ok(e) => std::path::PathBuf::from(e.to_string_lossy().trim_end_matches(" (deleted)")),
        Err(e) => return e,
    };
    let (next, _account_lock) = match Program::open(&exe, ACCOUNT_DESKTOP) {
        Ok(next) => next,
        Err(e) => return e,
    };
    olo_xdg::exec_self(std::process::Command::new(next.path()).env(ui::KEEPER_ENV, "1").env_remove(ui::KEPT_ENV).env_remove(olo_kit::restore::ENV))
}

/// Whether the version before this one (re-executing in place) had its
/// window open; its file read and removed.
fn window_was_open() -> bool {
    let Some(path) = std::env::var_os(olo_kit::restore::ENV) else { return false };
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let _ = std::fs::remove_file(&path);
    serde_json::from_str::<Value>(&text).is_ok_and(|v| v["open"] == true)
}

/// Asks the copy serving the gateway on `port` to open its window
/// (`/pool/open`); true if it will.
fn ask_to_open(port: u16) -> bool {
    let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) else { return false };
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    if write!(s, "POST /pool/open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").is_err() {
        return false;
    }
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    out.starts_with(b"HTTP/1.1 204")
}

/// Capture what's due a minute after the start, then whenever an install
/// folder of a client changes (a moment after: an update writes a few
/// things). Runs all client discovery (`capture::installed`, `agy --version`)
/// strictly off the UI thread.
fn follow_clients(shared: std::sync::Arc<olo_token_pool::gateway::Shared>) {
    let _ = std::thread::Builder::new().name("pool-clients".into()).spawn(move || {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let mut dirs: Vec<std::path::PathBuf> = Vec::new();
        for p in Provider::SERVED {
            if let Some(i) = olo_token_pool::capture::installed(p)
                && let Some(dir) = i.exe.parent()
                && !dirs.iter().any(|d| d == dir)
            {
                dirs.push(dir.to_owned());
            }
        }
        olo_token_pool::upstream::refresh_claude_version();
        let _watched = olo_kit::watch::watch_dir_entries(dirs, &[], move |_| {
            let _ = tx.send(());
        });
        // (What a capture killed with an earlier copy left: its sign-in
        // goes now.)
        olo_token_pool::capture::sweep_at_start();
        std::thread::sleep(Duration::from_secs(60));
        shared.capture(false);
        while rx.recv().is_ok() {
            // (Settled: what else came within the minute goes with it.)
            std::thread::sleep(Duration::from_secs(60));
            while rx.try_recv().is_ok() {}
            olo_token_pool::upstream::refresh_claude_version();
            olo_token_pool::upstream::refresh_agy_version();
            shared.capture(false);
        }
    });
}

/// Token Pool as a separate Antigravity sign-in's `xdg-open`
/// (`import::prepare_sign_in`): the page agy opens to sign in, opened as
/// the person opens one, their own environment put back
/// (`import::opening`), natively, and nothing but a web page. xdg-open's
/// exit statuses: 1, refused; 4, it couldn't be opened.
fn opener() -> std::process::ExitCode {
    let carrier = std::env::var(olo_token_pool::import::OPENER_ENV).ok();
    // (An argument that isn't text is never shown, nor anything of it: it
    // may hold a sign-in's own query. Astra's and Neon's reviews,
    // 2026-11-28: it was printed whole.)
    let args: Option<Vec<String>> = std::env::args_os().skip(1).map(|a| a.into_string().ok()).collect();
    let opening = match args {
        Some(args) => olo_token_pool::import::opening(carrier.as_deref(), &args),
        None if carrier.is_none() => Err("only the page a sign-in in Token Pool asks for is opened".to_owned()),
        None => Err("only a web page (http or https) is opened, not something that isn’t text".to_owned()),
    };
    let o = match opening {
        Ok(o) => o,
        Err(e) => {
            eprintln!("xdg-open (Token Pool’s): {e}");
            return std::process::ExitCode::from(1);
        }
    };
    for (k, v) in &o.env {
        // SAFETY: main's first work, before any thread (the crash handler
        // starts none).
        unsafe {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
    let mut status = 0;
    for url in o.urls {
        if let Err(e) = olo_xdg::open::open(&olo_xdg::open::Target::Url(url.clone())) {
            // (Its scheme and host alone: what follows is the sign-in's
            // own, its `state` and the account it's for.)
            eprintln!("xdg-open (Token Pool’s): {}: {e}", olo_token_pool::import::shown(&url));
            status = 4;
        }
    }
    std::process::ExitCode::from(status)
}

use olo_token_pool::replacement::{ACCOUNT_DESKTOP, Program};

#[used]
#[unsafe(link_section = ".olo.accounts")]
static ACCOUNTS: [u8; ACCOUNT_DESKTOP.len()] = *ACCOUNT_DESKTOP;

fn main() -> std::process::ExitCode {
    olo_crash::install();
    std::hint::black_box(&ACCOUNTS);
    // Started as a separate Antigravity sign-in's `xdg-open`: that alone,
    // before anything of the pool's or a window's.
    if std::env::args_os().next().is_some_and(|a| std::path::Path::new(&a).file_name().is_some_and(|n| n == "xdg-open")) {
        return opener();
    }
    // Started as a separate sign-in's launcher, in Terminal
    // (`signin::run`): the client's sign-in run with its environment set,
    // and followed to its end; that alone, too.
    if std::env::args_os().next().is_some_and(|a| std::path::Path::new(&a).file_name().is_some_and(|n| n == olo_token_pool::signin::LAUNCHER)) {
        let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
        return std::process::ExitCode::from(olo_token_pool::signin::run(&args).clamp(0, 255) as u8);
    }
    // The demo (made-up accounts, for pictures and the lint) is no pool:
    // it listens on ports of its own, any that are free, never the
    // gateway's and the proxy's. Where no pool ran, a demo took 17891 and
    // 17892 and was this computer's pool to every agent whose requests
    // go through them, with nothing behind it; where one ran (a Rex
    // host's), it only failed to ("Can't listen on 127.0.0.1:17891:
    // Address already in use", in every picture's log, 2026-11-26).
    let demo = aggregate::demo_enabled();
    if demo {
        // SAFETY: before any thread (the crash handler starts none: it
        // sets signal handlers, and is every program's first line, which
        // crates/crash/tests/every_program.rs holds each to).
        unsafe {
            std::env::set_var("OLO_POOL_PORT", "0");
            std::env::set_var("OLO_POOL_PROXY_PORT", "0");
        }
    }
    if std::env::var_os(ui::KEEPER_ENV).is_some() {
        return keeper();
    }
    // A session or install from before the rename (Tabula) carries on.
    // Demo mode never mutates live config/state directories.
    if !demo {
        olo_xdg::legacy::adopt();
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port = gateway::port();
    let has = |a: &str| args.iter().any(|x| x == a);
    if has("-h") || has("--help") {
        println!("{USAGE}");
        return std::process::ExitCode::SUCCESS;
    }
    if has("--status") {
        return status(port, has("--json"));
    }
    if has("--clients") {
        return clients_now(has("--json"));
    }
    if has("--capture") {
        return capture_now(port);
    }
    // (The demo is no pool and asks none. The pool's socket and Codex's
    // daemon these ask are those of whatever home the demo runs in: a
    // person's own pool turned off, on or restarted, and their Codex
    // daemon restarted, until 2026-12-10.)
    if demo && let Some(flag) = ["--off", "--on", "--restart", "--restart-codex-service"].into_iter().find(|f| has(f)) {
        eprintln!("olo-pool: the demo (OLO_POOL_DEMO) asks no pool and no Codex service, so it doesn’t run {flag}. Run it without OLO_POOL_DEMO.");
        return std::process::ExitCode::FAILURE;
    }
    if has("--off") {
        return ask_pool(&olo_token_pool::host::Ask::Power { on: false }, "Token Pool is off: Claude Code and Codex use their own sign-ins, from their next request.");
    }
    if has("--on") {
        return ask_pool(&olo_token_pool::host::Ask::Power { on: true }, "Token Pool is on.");
    }
    if has("--restart") {
        return ask_pool(&olo_token_pool::host::Ask::Restart, "Token Pool’s service is starting again; what it has under way finishes first.");
    }
    if let Some(i) = args.iter().position(|a| a == "--put-back") {
        // (The demo is no pool and touches nothing of the person's: the
        // clients' settings and the pool's record stay as they are, and
        // nothing is made beside them. Until 2026-12-09 it put them back
        // as the pool does; found-8.)
        if demo {
            eprintln!("olo-pool: the demo (OLO_POOL_DEMO) puts nothing back: run it without");
            return std::process::ExitCode::FAILURE;
        }
        let Some(p) = args.get(i + 1).and_then(|a| Provider::offered(a)) else {
            eprintln!("olo-pool: --put-back takes claude or codex");
            return std::process::ExitCode::FAILURE;
        };
        olo_token_pool::ownership::start();
        return match clients::put_back(p) {
            Ok(()) => {
                println!("{} is off the pool’s proxy (from its next start).", p.client());
                std::process::ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("olo-pool: {e}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if has("--restart-codex-service") {
        olo_token_pool::ownership::start();
        return match codex_daemon::restart_now() {
            Ok(pid) => {
                println!("Codex’s service restarted (pid {pid}).");
                std::process::ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("olo-pool: {e}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    let service = has("--service");
    // One gateway per computer: a test or nested session runs its own
    // only on a port of its own.
    if service && !olo_xdg::session::real() && std::env::var_os("OLO_POOL_PORT").is_none() {
        eprintln!("olo-pool: --service is for the real session (set OLO_POOL_PORT to try it)");
        return std::process::ExitCode::FAILURE;
    }
    // Handed the listening sockets by the copy before: this one is the
    // pool (`drain::listen`).
    let handed = std::env::var_os(olo_token_pool::drain::LISTENERS_ENV).is_some();
    // The session's copy, started while another serves the port already
    // (one that outlived the copy the session started before: Olo Doctor
    // quit that one while it finished handing over, Ben, 2026-11-07): it
    // keeps that one, rather than running beside it with no gateway (whose
    // window showed nothing, and took the launches), or ending (the session
    // started it again and again, and gave up).
    if !demo && service && !handed {
        let serving = olo_token_pool::drain::serving(port);
        if !serving.is_empty() {
            eprintln!("olo-pool: Token Pool (process {}) serves port {port} already; keeping it", serving.iter().map(i32::to_string).collect::<Vec<_>>().join(", "));
            if window_was_open() {
                ask_to_open(port);
            }
            let e = become_keeper();
            eprintln!("olo-pool: couldn’t keep it ({e})");
            return std::process::ExitCode::FAILURE;
        }
    }
    if !demo && instance::forward(APP_ID, &args) {
        return std::process::ExitCode::SUCCESS;
    }
    // Opened while the copy serving takes no launches (it is starting, as
    // an upgrade hands over to it): it is asked over the gateway, not
    // given a copy beside it with no gateway. (One from before
    // `/pool/open`: its launches, once it takes them.)
    if !demo && !service && !handed && std::env::var_os(olo_kit::restore::ENV).is_none() && !olo_token_pool::drain::serving(port).is_empty() {
        if ask_to_open(port) {
            return std::process::ExitCode::SUCCESS;
        }
        for _ in 0..25 {
            std::thread::sleep(Duration::from_millis(200));
            if instance::forward(APP_ID, &args) {
                return std::process::ExitCode::SUCCESS;
            }
        }
    }
    // (This copy is the pool: Antigravity's own setup is put back as it
    // starts — headless or not, the proxy ready or not — and said once.
    // Never the demo, which touches nothing of the person's, nor a
    // command that only asks the pool something.)
    if !demo {
        olo_token_pool::ownership::start();
        let retired = match clients::retire_agy() {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("pool: putting Antigravity’s setup back: {e}");
                clients::Retired::default()
            }
        };
        retire_sign_ins();
        // (What it had to leave in place, in the log: the banner that said
        // so in the window is gone, and so is the file that kept it.)
        for left in &retired.left {
            tracing::info!("pool: Antigravity’s setup left as it is: {left}");
        }
        let _ = std::fs::remove_file(olo_xdg::state_dir().join("pool").join("agy-notice.json"));
    }
    olo_kit::run(APP_ID, move |app| {
        olo_kit::background_app();
        let proxy = olo_kit::proxy();
        if !demo {
            instance::listen(APP_ID, proxy.clone());
        }
        let to_ui = proxy.clone();
        // In demo mode (`OLO_POOL_DEMO`), never open the live vault, create CA
        // files, bind loopback ports, listen for askings, migrate client
        // settings, or spawn daemon followers: run purely in-memory!
        let (shared, proxy_port) = if demo {
            let shared = Shared::new(olo_token_pool::store::Saved::default(), None, olo_token_pool::upstream::Upstreams::fake("http://127.0.0.1:9"), move || to_ui.send(ui::Msg::Changed));
            (shared, olo_token_pool::intercept::PORT)
        } else {
            let shared = Shared::launch(port, move || to_ui.send(ui::Msg::Changed));
            let to_ui = proxy.clone();
            shared.on_open(move || to_ui.send(ui::Msg::Open));
            // Whoever manages this pool besides its window, answered: the
            // commands above, and Olo Rex Client, which asks which accounts
            // it has and for those the person syncs to a host (`host::Ask`).
            // Its restart is this app's own (`ui::Msg::Restart`).
            if let Err(e) = olo_token_pool::host::serve_desktop(shared.clone()) {
                tracing::warn!("pool: its socket can’t be listened on ({e}): Olo Rex Client can’t sync accounts from it");
            }
            let to_ui = proxy.clone();
            shared.on_restart(move || to_ui.send(ui::Msg::Restart));
            // An account a pool from before kept on a Rex host is marked
            // with that host's id: named as Preferences ▸ Rex names it.
            olo_kit::settings::watch(|s| {
                aggregate::set_keepers(s.rex.hosts.iter().map(|h| (h.id.clone(), if h.label.trim().is_empty() { h.endpoint.clone() } else { h.label.clone() })).collect());
            });
            // Clients pointed at the pool the old way (an API endpoint of its
            // own) go through its proxy instead, once it is ready.
            let proxy_port = olo_token_pool::intercept::port();
            let s_mig = shared.clone();
            std::thread::spawn(move || {
                let ready = s_mig.wait_proxy_ready(Duration::from_secs(30));
                if ready.proxy_ok {
                    clients::migrate(proxy_port);
                }
            });
            // Codex's daemon, which outlives its windows, kept on the settings.
            codex_daemon::keep_following(Duration::from_secs(10));
            // What the clients send, captured for each account (`capture`): a
            // minute after the pool starts, and whenever a client changes (its
            // install folder watched: an update points `claude` or `codex`
            // there at another version), each account whose capture is of
            // another install.
            if service {
                follow_clients(shared.clone());
            }
            (shared, proxy_port)
        };
        // (The app's state lives in the hub the app's looper keeps.)
        ui::start(app, ui::Hub::new(shared, proxy_port, proxy), service);
    });
    std::process::ExitCode::SUCCESS
}
