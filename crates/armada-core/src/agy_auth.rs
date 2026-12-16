//! Direct host provider interactive sign-in / account-switch manager for
//! Antigravity (`agy`), Claude Code (`claude`), and Codex (`codex`).
//!
//! Used whenever a harness authenticates directly on the remote host rather than
//! routing through Token Pool (always for Antigravity; and for Claude Code / Codex
//! whenever "Use Token Pool" is toggled off on the Providers tab):
//!
//! 1. Spawns the official CLI inside a private `0700` staging `HOME` (so cancelling
//!    or failing NEVER clobbers an existing working account), stripping all Token Pool
//!    proxy/CA env vars and isolating `DBUS_SESSION_BUS_ADDRESS`.
//! 2. Captures the exact sign-in URL via a staging `xdg-open` shim (with PTY fallback)
//!    and any one-time device verification code (for `codex login --device-auth`).
//! 3. Accepts pasted authorization codes (`agy` / `claude`) and writes them to the PTY.
//! 4. Once the CLI writes a valid credential file into staging, atomically installs it
//!    (`0600`) into the host user's real `$HOME` and removes the staging directory.

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use olo_armada_proto::{AgyAuthStatus, AgyLoginSession, AgyLoginState, CliKind, new_id};
use olo_armada_pty::{PtySession, PtySpawnConfig};
use olo_sync::Mutex;

const AGY_TOKEN_REL: &str = ".gemini/antigravity-cli/antigravity-oauth-token";
const CLAUDE_TOKEN_REL: &str = ".claude/.credentials.json";
const CODEX_TOKEN_REL: &str = ".codex/auth.json";

/// Environment variables stripped during direct sign-in so the CLI never routes through
/// Token Pool or short-circuits via an API key / keyring.
const STRIP_ENV: &[&str] = &[
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "ALL_PROXY",
    "https_proxy",
    "http_proxy",
    "all_proxy",
    "SSL_CERT_FILE",
    "AGY_CA_CERT",
    "NODE_EXTRA_CA_CERTS",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "AGY_ADC_AUTH",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GNOME_KEYRING_CONTROL",
];

struct ActiveLogin {
    cli: CliKind,
    snapshot: Mutex<AgyLoginSession>,
    pty: Mutex<Option<Arc<PtySession>>>,
    staging_dir: PathBuf,
    cancelled: AtomicBool,
    code_submitted: AtomicBool,
}

/// Manages host direct provider account status and interactive OAuth / device-code flows.
pub struct AgyAuthManager {
    pub(crate) engine: std::sync::OnceLock<std::sync::Weak<crate::ArmadaEngine>>,
    state_dir: PathBuf,
    home_dir: PathBuf,
    /// A program to run for a harness in place of the one found (a test's fake: never the
    /// real one on the account's PATH).
    cli_overrides: Mutex<HashMap<CliKind, PathBuf>>,
    sessions: Mutex<HashMap<String, Arc<ActiveLogin>>>,
}

impl AgyAuthManager {
    fn admit(&self, cli: CliKind) -> Result<Option<std::fs::File>, String> {
        let Some(engine) = self.engine.get() else { return Ok(None) };
        engine.upgrade().ok_or("Cancelled")?.admit_program(cli)
    }

    pub(crate) fn cancel_program(&self, cli: CliKind) {
        let sessions = self.sessions.lock().unwrap().iter().filter(|(_, s)| s.cli == cli).map(|(id, _)| id.clone()).collect::<Vec<_>>();
        for id in sessions {
            let _ = self.cancel_login(&id);
        }
    }

    pub fn new(state_dir: PathBuf, home_dir: PathBuf) -> Self {
        Self { engine: Default::default(), state_dir, home_dir, cli_overrides: Mutex::new(HashMap::new()), sessions: Mutex::new(HashMap::new()) }
    }

    /// Runs `program` for harness `cli` from now on (a test's fake).
    #[cfg(test)]
    pub fn override_cli(&self, cli: CliKind, program: PathBuf) {
        self.cli_overrides.lock().unwrap_or_else(|e| e.into_inner()).insert(cli, program);
    }

    #[cfg(test)]
    pub fn with_agy_binary(state_dir: PathBuf, home_dir: PathBuf, agy_bin: PathBuf) -> Self {
        let mut cli_overrides = HashMap::new();
        cli_overrides.insert(CliKind::Antigravity, agy_bin);
        Self { engine: Default::default(), state_dir, home_dir, cli_overrides: Mutex::new(cli_overrides), sessions: Mutex::new(HashMap::new()) }
    }

    /// Inspect current host Antigravity (`agy`) sign-in status.
    pub fn status(&self) -> AgyAuthStatus {
        self.status_for(CliKind::Antigravity)
    }

    /// Inspect direct host sign-in status for any supported harness (`agy`, `claude`, `codex`, `pi`).
    pub fn status_for(&self, cli: CliKind) -> AgyAuthStatus {
        let cli_available = self.find_cli_binary(cli).is_some();
        let Some(rel_path) = token_rel_path(cli) else {
            return AgyAuthStatus {
                cli_available,
                signed_in: cli_available,
                email: None,
                auth_method: Some("endpoint".into()),
                expires_at: None,
                detail: Some("Direct host endpoint configuration".into()),
            };
        };

        let token_path = self.home_dir.join(rel_path);
        // (As any file the provider's program writes: a pipe there held whoever asked.)
        let read = std::fs::symlink_metadata(&token_path).and_then(|_| read_regular_bounded(&token_path, MAX_TOKEN_FILE).ok_or_else(|| std::io::Error::other("it isn’t a file of at most 1 MiB")));
        match read {
            Ok(bytes) => match parse_token_metadata(cli, &bytes) {
                Ok(meta) => AgyAuthStatus {
                    cli_available,
                    signed_in: true,
                    email: meta.email,
                    auth_method: meta.auth_method,
                    expires_at: meta.expires_at,
                    detail: Some(format!("Direct host sign-in ({})", cli_display_name(cli))),
                },
                Err(why) => AgyAuthStatus { cli_available, signed_in: false, email: None, auth_method: None, expires_at: None, detail: Some(format!("Stored credentials invalid: {why}")) },
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => AgyAuthStatus {
                cli_available,
                signed_in: false,
                email: None,
                auth_method: None,
                expires_at: None,
                detail: Some(if cli_available {
                    format!("Not signed in directly — click Switch Account… to sign in to {}", cli_display_name(cli))
                } else {
                    format!("{} CLI (`{}`) is not installed on this host.", cli_display_name(cli), cli.as_str())
                }),
            },
            Err(e) => {
                AgyAuthStatus { cli_available, signed_in: false, email: None, auth_method: None, expires_at: None, detail: Some(format!("Unable to read {} sign-in: {e}", cli_display_name(cli))) }
            }
        }
    }

    /// Start an interactive Google OAuth sign-in / account-switch session for Antigravity (`agy`).
    pub fn start_login(self: &Arc<Self>) -> Result<AgyLoginSession, String> {
        self.start_login_for(CliKind::Antigravity)
    }

    /// Start an interactive direct sign-in / account-switch session for `agy`, `claude`, or `codex`.
    pub fn start_login_for(self: &Arc<Self>, cli: CliKind) -> Result<AgyLoginSession, String> {
        if !matches!(cli, CliKind::Antigravity | CliKind::Claude | CliKind::Codex) {
            return Err(format!("{} does not use interactive browser OAuth sign-in.", cli_display_name(cli)));
        }
        if let Some(engine) = self.engine.get().and_then(|e| e.upgrade()) {
            engine.watch_account_files();
        }
        let admitted = self.admit(cli)?;
        let (bin_path, prefix) = self.command(cli).ok_or_else(|| format!("{} CLI (`{}`) was not found on this host.", cli_display_name(cli), cli.as_str()))?;

        // Cancel any lingering in-progress login sessions so only one runs at a time.
        let old_ids: Vec<String> = self.sessions.lock().unwrap().keys().cloned().collect();
        for oid in old_ids {
            let _ = self.cancel_login(&oid);
        }

        let login_id = new_id();
        let staging_dir = self.state_dir.join(format!("provider-signin-{}-{login_id}", cli.as_str()));
        let bin_dir = staging_dir.join("bin");
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&bin_dir).map_err(|e| format!("create staging dir: {e}"))?;

        let url_file = staging_dir.join("auth-url.txt");
        let shim_path = bin_dir.join("xdg-open");
        write_xdg_open_shim(&shim_path, &url_file)?;

        let mut env = BTreeMap::new();
        env.insert("HOME".into(), staging_dir.to_string_lossy().to_string());
        env.insert("XDG_CONFIG_HOME".into(), staging_dir.join(".config").to_string_lossy().to_string());
        env.insert("XDG_DATA_HOME".into(), staging_dir.join(".local/share").to_string_lossy().to_string());
        env.insert("XDG_CACHE_HOME".into(), staging_dir.join(".cache").to_string_lossy().to_string());
        env.insert("DBUS_SESSION_BUS_ADDRESS".into(), format!("unix:path={}/no-bus", staging_dir.display()));
        env.insert("BROWSER".into(), shim_path.to_string_lossy().to_string());
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("NO_COLOR".into(), "1".into());
        let path = crate::account_path::path(&self.home_dir, Some(&bin_path), None);
        env.insert("PATH".into(), format!("{}:{path}", bin_dir.display()));

        let mut cfg = login_config(cli, bin_path, staging_dir.clone(), env, Default::default());
        cfg.argv.splice(1..1, prefix);

        let pty = PtySession::spawn("provider-auth".into(), login_id.clone(), &cfg, None).map_err(|e| format!("spawn {} sign-in: {e}", cli_display_name(cli)))?;

        let initial = AgyLoginSession {
            login_id: login_id.clone(),
            cli: Some(cli),
            state: AgyLoginState::Starting,
            auth_url: None,
            device_code: None,
            email: None,
            detail: Some(format!("Starting {} sign-in…", cli_display_name(cli))),
            error: None,
        };
        let active = Arc::new(ActiveLogin {
            cli,
            snapshot: Mutex::new(initial),
            pty: Mutex::new(Some(pty)),
            staging_dir: staging_dir.clone(),
            cancelled: AtomicBool::new(false),
            code_submitted: AtomicBool::new(false),
        });
        self.sessions.lock().unwrap().insert(login_id.clone(), active.clone());

        let home_dir = self.home_dir.clone();
        drop(admitted);
        let manager = self.clone();
        let active_bg = active.clone();
        let _ = std::thread::Builder::new().name(format!("prov-login-{}", &login_id[..8.min(login_id.len())])).spawn(move || {
            drive_login_session(active_bg, home_dir, url_file, &manager);
        });

        // Wait briefly so the initial RPC reply already includes the OAuth URL / device code when CLI responds fast.
        let deadline = Instant::now() + Duration::from_millis(3500);
        while Instant::now() < deadline {
            let snap = active.snapshot.lock().unwrap().clone();
            if snap.auth_url.is_some() || matches!(snap.state, AgyLoginState::Completed | AgyLoginState::Failed | AgyLoginState::Cancelled) {
                return Ok(snap);
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        Ok(active.snapshot.lock().unwrap().clone())
    }

    /// Return the current snapshot of a login session.
    pub fn poll_login(&self, login_id: &str) -> Result<AgyLoginSession, String> {
        let active = self.sessions.lock().unwrap().get(login_id).cloned().ok_or_else(|| format!("unknown provider login session {login_id}"))?;
        Ok(active.snapshot.lock().unwrap().clone())
    }

    /// Submit the OAuth authorization code pasted by the operator (`agy` / `claude`).
    pub fn submit_code(&self, login_id: &str, code: &str) -> Result<AgyLoginSession, String> {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return Err("Authorization code cannot be empty.".into());
        }
        if trimmed.chars().any(|c| c.is_control()) {
            return Err("Authorization code must be a single line without control characters.".into());
        }
        let active = self.sessions.lock().unwrap().get(login_id).cloned().ok_or_else(|| format!("unknown provider login session {login_id}"))?;

        let admitted = self.admit(active.cli)?;
        let pty = active.pty.lock().unwrap().clone().ok_or_else(|| format!("{} sign-in session is no longer running.", cli_display_name(active.cli)))?;

        if !pty.is_alive() {
            return Err(format!("{} sign-in process already exited. Start a new sign-in.", cli_display_name(active.cli)));
        }

        let mut payload = trimmed.as_bytes().to_vec();
        payload.push(b'\r');
        pty.write_input(payload).map_err(|e| format!("send authorization code: {e}"))?;
        active.code_submitted.store(true, Ordering::SeqCst);
        drop(admitted);
        {
            let mut snap = active.snapshot.lock().unwrap();
            if !matches!(snap.state, AgyLoginState::Completed | AgyLoginState::Failed | AgyLoginState::Cancelled) {
                snap.state = AgyLoginState::Exchanging;
                snap.detail = Some(format!("Exchanging authorization code with {}…", cli_display_name(active.cli)));
                snap.error = None;
            }
        }

        let deadline = Instant::now() + Duration::from_millis(2500);
        while Instant::now() < deadline {
            let snap = active.snapshot.lock().unwrap().clone();
            if matches!(snap.state, AgyLoginState::Completed | AgyLoginState::Failed | AgyLoginState::Cancelled) {
                return Ok(snap);
            }
            std::thread::sleep(Duration::from_millis(75));
        }
        Ok(active.snapshot.lock().unwrap().clone())
    }

    /// Cancel an active sign-in session and delete its staging directory without touching existing credentials.
    pub fn cancel_login(&self, login_id: &str) -> Result<AgyLoginSession, String> {
        let active = self.sessions.lock().unwrap().get(login_id).cloned().ok_or_else(|| format!("unknown provider login session {login_id}"))?;
        active.cancelled.store(true, Ordering::SeqCst);
        if let Some(pty) = active.pty.lock().unwrap().take() {
            pty.terminate(Duration::from_millis(200));
        }
        let _ = std::fs::remove_dir_all(&active.staging_dir);
        let mut snap = active.snapshot.lock().unwrap();
        if !matches!(snap.state, AgyLoginState::Completed) {
            snap.state = AgyLoginState::Cancelled;
            snap.detail = Some(format!("Sign-in cancelled. Existing {} account unchanged.", cli_display_name(active.cli)));
        }
        Ok(snap.clone())
    }

    /// Use the configured program if present, otherwise search the account's PATH.
    pub fn find_cli_binary(&self, cli: CliKind) -> Option<PathBuf> {
        self.command(cli).map(|(path, _)| path)
    }

    fn command(&self, cli: CliKind) -> Option<(PathBuf, Vec<String>)> {
        if let Some(engine) = self.engine.get() {
            return engine.upgrade()?.program_command(cli);
        }
        self.detected(cli).map(|path| (path, Vec::new()))
    }

    pub(crate) fn detected(&self, cli: CliKind) -> Option<PathBuf> {
        if let Some(custom) = self.cli_overrides.lock().unwrap_or_else(|e| e.into_inner()).get(&cli) {
            return custom.is_file().then(|| custom.clone());
        }
        find_program(&self.home_dir, cli)
    }
}

pub use crate::account_path::account_bin_dirs;

/// Find a provider program on the same PATH its agent will use.
pub fn find_program(home: &Path, cli: CliKind) -> Option<PathBuf> {
    crate::account_path::find(home, cli.as_str())
}

pub fn cli_display_name(cli: CliKind) -> &'static str {
    match cli {
        CliKind::Claude => "Claude Code",
        CliKind::Codex => "Codex",
        CliKind::Antigravity => "Antigravity",
        CliKind::Pi => "Pi",
        CliKind::Command => "Command",
    }
}

pub(crate) fn private_config(cli: CliKind, bin: PathBuf, root: PathBuf, path: String) -> PtySpawnConfig {
    let mut env = BTreeMap::from([
        ("HOME".into(), root.to_string_lossy().into_owned()),
        ("DBUS_SESSION_BUS_ADDRESS".into(), "unix:path=/dev/null".into()),
        ("TERM".into(), "xterm-256color".into()),
        ("PATH".into(), path),
        ("BROWSER".into(), "/bin/false".into()),
        ("DISABLE_AUTOUPDATER".into(), "1".into()),
        ("CLAUDE_CODE_DISABLE_AUTO_MEMORY".into(), "1".into()),
    ]);
    for (name, path) in [("XDG_CONFIG_HOME", ".config"), ("XDG_CACHE_HOME", ".cache"),
        ("XDG_DATA_HOME", ".local/share"), ("XDG_STATE_HOME", ".local/state"), ("TMPDIR", "tmp")] {
        env.insert(name.into(), root.join(path).to_string_lossy().into_owned());
    }
    login_config(cli, bin, root, env, olo_armada_pty::Inherit::Nothing)
}

fn login_config(cli: CliKind, bin_path: PathBuf, staging_dir: PathBuf, mut env: BTreeMap<String, String>, inherit: olo_armada_pty::Inherit) -> PtySpawnConfig {
    let bin_s = bin_path.to_string_lossy().to_string();
    let argv = match cli {
        CliKind::Antigravity => vec![bin_s],
        CliKind::Claude => {
            env.insert("CLAUDE_CONFIG_DIR".into(), staging_dir.join(".claude").to_string_lossy().to_string());
            vec![bin_s, "auth".into(), "login".into()]
        }
        CliKind::Codex => {
            env.insert("CODEX_HOME".into(), staging_dir.join(".codex").to_string_lossy().to_string());
            vec![bin_s, "-c".into(), "cli_auth_credentials_store=\"file\"".into(), "login".into(), "--device-auth".into()]
        }
        _ => unreachable!(),
    };

    PtySpawnConfig {
        argv,
        cwd: staging_dir.clone(),
        cols: 160,
        rows: 48,
        env,
        env_strip: STRIP_ENV.iter().map(|s| (*s).to_owned()).collect(),
        allow_token_pool: false,
        // (Started on the thread of the person who asked, which ends long before the
        // sign-in does: never bound to it by an init's parent-death signal.)
        init: None,
        supervise: None,
        run: 0,
        personal: false,
        inherit,
        job: None,
        gate: None,
    }
}

fn token_rel_path(cli: CliKind) -> Option<&'static str> {
    match cli {
        CliKind::Antigravity => Some(AGY_TOKEN_REL),
        CliKind::Claude => Some(CLAUDE_TOKEN_REL),
        CliKind::Codex => Some(CODEX_TOKEN_REL),
        CliKind::Pi | CliKind::Command => None,
    }
}

struct TokenMeta {
    email: Option<String>,
    auth_method: Option<String>,
    expires_at: Option<String>,
}

fn parse_token_metadata(cli: CliKind, bytes: &[u8]) -> Result<TokenMeta, String> {
    let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| format!("invalid JSON: {e}"))?;
    match cli {
        CliKind::Antigravity => {
            let access = v.get("token").and_then(|t| t.get("access_token")).and_then(|s| s.as_str()).map(str::trim).unwrap_or("");
            if access.is_empty() {
                return Err("missing access_token".into());
            }
            let email = v.get("id_token_email").and_then(|s| s.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
            let auth_method = v.get("auth_method").and_then(|s| s.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
            let expires_at = v.get("token").and_then(|t| t.get("expiry")).and_then(|s| s.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
            Ok(TokenMeta { email, auth_method, expires_at })
        }
        CliKind::Claude => {
            let oauth = v.get("claudeAiOauth").or_else(|| v.get("oauth"));
            let access = oauth.and_then(|o| o.get("accessToken").or_else(|| o.get("access_token"))).and_then(|s| s.as_str()).map(str::trim).unwrap_or("");
            if access.is_empty() {
                return Err("missing Claude OAuth accessToken".into());
            }
            let email = v.get("email").or_else(|| oauth.and_then(|o| o.get("email"))).and_then(|s| s.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
            let sub = oauth.and_then(|o| o.get("subscriptionType")).and_then(|s| s.as_str()).map(ToOwned::to_owned);
            Ok(TokenMeta { email, auth_method: sub.or_else(|| Some("oauth".into())), expires_at: None })
        }
        CliKind::Codex => {
            let tokens = v.get("tokens");
            let access = tokens.and_then(|t| t.get("access_token")).and_then(|s| s.as_str()).map(str::trim).unwrap_or("");
            let api_key = v.get("OPENAI_API_KEY").and_then(|s| s.as_str()).map(str::trim).unwrap_or("");
            if access.is_empty() && api_key.is_empty() {
                return Err("missing Codex access_token".into());
            }
            let email = tokens.and_then(|t| t.get("id_token")).and_then(|s| s.as_str()).and_then(extract_jwt_email);
            Ok(TokenMeta { email, auth_method: Some(if !access.is_empty() { "oauth".into() } else { "api_key".into() }), expires_at: None })
        }
        _ => Err("unsupported CLI".into()),
    }
}

fn extract_jwt_email(jwt: &str) -> Option<String> {
    let payload_b64 = jwt.split('.').nth(1)?;
    // Minimal URL-safe base64 decoder without extra crate dep.
    let mut bytes = Vec::with_capacity((payload_b64.len() * 3) / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in payload_b64.bytes() {
        let val = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push(((buf >> bits) & 0xff) as u8);
        }
    }
    let val: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    val.get("email").and_then(|s| s.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned)
}

fn write_xdg_open_shim(shim_path: &Path, url_file: &Path) -> Result<(), String> {
    let url_quoted = shell_single_quote(&url_file.to_string_lossy());
    let tmp_quoted = shell_single_quote(&format!("{}.tmp", url_file.display()));
    let script = format!("#!/bin/sh\ncase \"$1\" in\n  https://*|http://*)\n    printf '%s\\n' \"$1\" > {tmp_quoted} && mv -f {tmp_quoted} {url_quoted}\n    ;;\nesac\nexit 0\n");
    std::fs::write(shim_path, script).map_err(|e| format!("write xdg-open shim: {e}"))?;
    std::fs::set_permissions(shim_path, std::fs::Permissions::from_mode(0o755)).map_err(|e| format!("chmod xdg-open shim: {e}"))?;
    Ok(())
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn drive_login_session(active: Arc<ActiveLogin>, real_home: PathBuf, url_file: PathBuf, manager: &AgyAuthManager) {
    let rel = token_rel_path(active.cli).unwrap_or(AGY_TOKEN_REL);
    let staging_token = active.staging_dir.join(rel);
    let install = |bytes: &[u8]| {
        let _admitted = manager.admit(active.cli)?;
        if active.cancelled.load(Ordering::SeqCst) {
            return Err("Cancelled".to_owned());
        }
        install_token_atomic(&real_home, rel, bytes)
    };
    let deadline = Instant::now() + Duration::from_secs(600);
    let mut selected_oauth = false;

    while Instant::now() < deadline {
        if active.cancelled.load(Ordering::SeqCst) {
            break;
        }

        // 1. Check whether CLI wrote a valid credential file into staging.
        if let Some(bytes) = read_regular_bounded(&staging_token, MAX_TOKEN_FILE)
            && let Ok(meta) = parse_token_metadata(active.cli, &bytes)
        {
            match install(&bytes) {
                Ok(()) => {
                    let mut snap = active.snapshot.lock().unwrap();
                    snap.state = AgyLoginState::Completed;
                    snap.email = meta.email.clone();
                    snap.error = None;
                    snap.detail = Some(match meta.email {
                        Some(ref em) => format!("Signed in to {} as {em}", cli_display_name(active.cli)),
                        None => format!("Signed in to {} successfully.", cli_display_name(active.cli)),
                    });
                }
                Err(why) => {
                    let mut snap = active.snapshot.lock().unwrap();
                    snap.state = AgyLoginState::Failed;
                    snap.error = Some(why);
                }
            }
            cleanup_session(&active);
            return;
        }

        let pty_opt = active.pty.lock().unwrap().clone();
        let Some(pty) = pty_opt else { break };
        let screen = pty.plain_text(48);

        // 2. For Antigravity, auto-select `1. Google OAuth` when the login chooser renders.
        if active.cli == CliKind::Antigravity && !selected_oauth && (screen.contains("Select login method") || screen.contains("Google OAuth")) {
            selected_oauth = true;
            let _ = pty.write_input(b"\r".to_vec());
            let mut snap = active.snapshot.lock().unwrap();
            snap.detail = Some("Selecting Google OAuth and waiting for sign-in URL…".into());
        }

        // 3. Extract the OAuth / device verification URL and optional device code.
        let need_url = active.snapshot.lock().unwrap().auth_url.is_none();
        let need_code = active.cli == CliKind::Codex && active.snapshot.lock().unwrap().device_code.is_none();
        if need_url || need_code {
            let found_url = if need_url { read_url_file(&url_file).or_else(|| extract_oauth_url_from_screen(&screen)) } else { None };
            let found_device_code = if need_code { extract_device_code(&screen) } else { None };
            if found_url.is_some() || found_device_code.is_some() {
                let mut snap = active.snapshot.lock().unwrap();
                if let Some(url) = found_url {
                    snap.auth_url = Some(url);
                }
                if let Some(dc) = found_device_code {
                    snap.device_code = Some(dc);
                }
                if snap.auth_url.is_some() && matches!(snap.state, AgyLoginState::Starting) {
                    snap.state = AgyLoginState::AwaitingCode;
                    snap.detail = Some(if snap.device_code.is_some() {
                        "Open the URL in your browser and enter the one-time code shown above. Sign-in finishes automatically.".into()
                    } else {
                        "Open the URL in your browser, sign in, and paste the authorization code below.".into()
                    });
                }
            }
        }

        // 4. Handle exit.
        if !pty.is_alive() {
            if let Some(bytes) = read_regular_bounded(&staging_token, MAX_TOKEN_FILE)
                && let Ok(meta) = parse_token_metadata(active.cli, &bytes)
            {
                if let Err(why) = install(&bytes) {
                    let mut snap = active.snapshot.lock().unwrap();
                    snap.state = AgyLoginState::Failed;
                    snap.error = Some(why);
                } else {
                    let mut snap = active.snapshot.lock().unwrap();
                    snap.state = AgyLoginState::Completed;
                    snap.email = meta.email.clone();
                    snap.error = None;
                    snap.detail = Some(match meta.email {
                        Some(ref em) => format!("Signed in to {} as {em}", cli_display_name(active.cli)),
                        None => format!("Signed in to {} successfully.", cli_display_name(active.cli)),
                    });
                }
                cleanup_session(&active);
                return;
            }
            if !active.cancelled.load(Ordering::SeqCst) {
                let code = pty.exit_code().unwrap_or(-1);
                let mut snap = active.snapshot.lock().unwrap();
                if !matches!(snap.state, AgyLoginState::Completed | AgyLoginState::Cancelled) {
                    snap.state = AgyLoginState::Failed;
                    snap.error = Some(format!("{} sign-in exited before completing (exit {code}).", cli_display_name(active.cli)));
                    snap.detail = Some(format!("Existing {} account was left untouched.", cli_display_name(active.cli)));
                }
            }
            cleanup_session(&active);
            return;
        }

        if active.code_submitted.load(Ordering::SeqCst) && (screen.contains("invalid_grant") || screen.contains("Failed to exchange") || screen.contains("authentication failed")) {
            let mut snap = active.snapshot.lock().unwrap();
            if matches!(snap.state, AgyLoginState::Exchanging) {
                snap.state = AgyLoginState::AwaitingCode;
                snap.error = Some("Provider rejected that authorization code. Try signing in again or paste a fresh code.".into());
                active.code_submitted.store(false, Ordering::SeqCst);
            }
        }

        std::thread::sleep(Duration::from_millis(80));
    }

    if !active.cancelled.load(Ordering::SeqCst) {
        let mut snap = active.snapshot.lock().unwrap();
        if !matches!(snap.state, AgyLoginState::Completed | AgyLoginState::Failed | AgyLoginState::Cancelled) {
            snap.state = AgyLoginState::Failed;
            snap.error = Some(format!("{} sign-in timed out after 10 minutes.", cli_display_name(active.cli)));
        }
    }
    cleanup_session(&active);
}

fn cleanup_session(active: &ActiveLogin) {
    if let Some(pty) = active.pty.lock().unwrap().take()
        && pty.is_alive()
    {
        pty.terminate(Duration::from_millis(200));
    }
    let _ = std::fs::remove_dir_all(&active.staging_dir);
}

fn read_url_file(url_file: &Path) -> Option<String> {
    let raw = String::from_utf8(read_regular_bounded(url_file, 64 * 1024)?).ok()?;
    let trimmed = raw.trim();
    if (trimmed.starts_with("https://") || trimmed.starts_with("http://")) && !trimmed.contains(char::is_whitespace) { Some(trimmed.to_owned()) } else { None }
}

fn extract_oauth_url_from_screen(screen: &str) -> Option<String> {
    let start = screen
        .find("https://accounts.google.com/")
        .or_else(|| screen.find("https://auth.openai.com/"))
        .or_else(|| screen.find("https://claude.ai/"))
        .or_else(|| screen.find("https://console.anthropic.com/"))
        .or_else(|| screen.find("https://"))?;
    let tail = &screen[start..];
    let mut url = String::new();
    for line in tail.lines() {
        let part = line.trim();
        if part.is_empty() {
            if !url.is_empty() {
                break;
            }
            continue;
        }
        if !url.is_empty() && (part.contains(' ') || part.starts_with('─') || part.starts_with("Copy ") || part.starts_with('(')) {
            break;
        }
        url.push_str(part);
        if part.len() < 70 {
            break;
        }
    }
    (url.starts_with("https://") && url.len() > 20).then_some(url)
}

/// Extract a device-auth verification code like `ABCD-12345` printed by `codex login --device-auth`.
fn extract_device_code(screen: &str) -> Option<String> {
    for tok in screen.split_whitespace() {
        let clean = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
        if let Some((a, b)) = clean.split_once('-')
            && (3..=5).contains(&a.len())
            && (4..=6).contains(&b.len())
            && a.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            && b.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            return Some(clean.to_owned());
        }
    }
    None
}

/// The most a provider's token file is read of.
const MAX_TOKEN_FILE: u64 = 1024 * 1024;

/// `path`'s bytes where it is a regular file of at most `max` (not a link, a pipe or a
/// device): what the provider's program wrote, which it could make anything. (Read whole by
/// its name, a pipe there held the sign-in past its ten minutes.)
pub(crate) fn read_regular_bounded(path: &Path, max: u64) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file() || meta.len() > max {
        return None;
    }
    let mut out = Vec::new();
    file.take(max + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= max).then_some(out)
}

fn install_token_atomic(real_home: &Path, rel_path: &str, token_bytes: &[u8]) -> Result<(), String> {
    let target = real_home.join(rel_path);
    let parent = target.parent().ok_or_else(|| "invalid token path".to_owned())?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(parent).map_err(|e| format!("create provider config dir: {e}"))?;

    // (A name of its own, made new, never through a link: one guessed and left there as a
    // link had this write go to whatever it led to.)
    let tmp = parent.join(format!(".armada-auth-token.tmp.{}", new_id()));
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).custom_flags(libc::O_NOFOLLOW).mode(0o600).open(&tmp).map_err(|e| format!("create temp token file: {e}"))?;
        f.write_all(token_bytes).map_err(|e| format!("write temp token file: {e}"))?;
        f.sync_all().map_err(|e| format!("sync temp token file: {e}"))?;
    }
    std::fs::rename(&tmp, &target).map_err(|e| format!("install provider token: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies the complete interactive Antigravity sign-in lifecycle against a mock `agy` CLI:
    /// login chooser auto-select -> unwrapped OAuth URL capture via xdg-open shim -> code submission ->
    /// atomic 0600 token installation -> status reflects the new email without leaking tokens.
    #[test]
    fn interactive_agy_login_captures_url_submits_code_and_installs_token() {
        let root = crate::engine::tests::short_test_dir("aa");
        let state_dir = root.join("state");
        let home_dir = root.join("home");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::create_dir_all(&home_dir).unwrap();

        let fake_agy = root.join("fake-agy");
        std::fs::write(
            &fake_agy,
            r#"#!/bin/sh
echo "Welcome to the Antigravity CLI. You are currently not signed in."
echo "Select login method:"
echo " > 1. Google OAuth"
IFS= read -r _choice
xdg-open "https://accounts.google.com/o/oauth2/auth?client_id=test&state=xyz123"
echo "Paste the authorization code below:"
IFS= read -r code
if [ "$code" = "VALID-CODE-42" ]; then
  mkdir -p "$HOME/.gemini/antigravity-cli"
  printf '{"token":{"access_token":"tok_secret_123","refresh_token":"ref_456","expiry":"2026-12-31T00:00:00Z"},"auth_method":"consumer","id_token_email":"sam@example.com"}' > "$HOME/.gemini/antigravity-cli/antigravity-oauth-token"
  echo "Signed in!"
  exit 0
fi
echo "Failed to exchange code: invalid_grant"
exit 1
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mgr = Arc::new(AgyAuthManager::with_agy_binary(state_dir, home_dir.clone(), fake_agy));
        let before = mgr.status();
        assert!(before.cli_available);
        assert!(!before.signed_in);

        let started = mgr.start_login().unwrap();
        assert_eq!(started.state, AgyLoginState::AwaitingCode, "expected AwaitingCode: {started:?}");
        assert_eq!(started.auth_url.as_deref(), Some("https://accounts.google.com/o/oauth2/auth?client_id=test&state=xyz123"));

        // (The code's answer may come after submit_code's own wait, on a busy host: the app
        // polls for it then, as here.)
        let mut done = mgr.submit_code(&started.login_id, "VALID-CODE-42").unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while done.state == AgyLoginState::Exchanging && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
            done = mgr.poll_login(&started.login_id).unwrap();
        }
        assert_eq!(done.state, AgyLoginState::Completed, "expected Completed: {done:?}");
        assert_eq!(done.email.as_deref(), Some("sam@example.com"));

        let after = mgr.status();
        assert!(after.signed_in);
        assert_eq!(after.email.as_deref(), Some("sam@example.com"));
        assert_eq!(after.auth_method.as_deref(), Some("consumer"));

        let installed = home_dir.join(AGY_TOKEN_REL);
        let mode = std::fs::metadata(&installed).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "token file must be 0600");

        // Verify device-code extraction helper for Codex --device-auth.
        assert_eq!(extract_device_code("Enter code WXYZ-98765 at https://auth.openai.com/codex/device"), Some("WXYZ-98765".into()));

    }
}
