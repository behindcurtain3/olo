//! Rex's windows besides the workspace:
//! - Hosts: the hosts Rex knows, how each stands, and the ports
//!   forwarded from them;
//! - Remote Access: this computer's own Rex server reached over
//!   Tailscale, and a device paired with it by a code to scan;
//! - Diagnostics: the facts of the server and of this app, to copy;
//! - the question an SSH connection asks (a password, a host key to
//!   trust).
//!
//! Rex has no settings window of its own. What it does for whom is
//! Preferences ▸ Rex (the desktop's settings: `shared`); its keys are
//! Preferences ▸ Keyboard; a window's quick choices are its Settings
//! menu. (It came with a window of eight sections, most of whose
//! controls had nothing behind them.)

use std::sync::Arc;

use olo_kit::{
    Bounds, Element, IntoElement as _, ParentElement as _, SharedString, Styled as _, WindowCx, canvas, div, metrics as m, point, px, size, style, theme,
    widgets::{Button, StringView},
};
use olo_rex_client::{AgentStatus, SshAskpass};
use olo_sync::{Condvar, Mutex};
use zeroize::Zeroizing;

use crate::hub::{HostConnState, RexHub};

// (The status light of every window of Rex's is the kit's.)
pub use olo_kit::widgets::{LIGHT, Light, light_of};
// (The parts the Host and Rex Server pages are made of too, which
// Preferences draws: theirs, under their names here.)
pub use olo_rex_panels::parts::{host_state, light_for};

/// A host in the Hosts window's list: its name and address, how it
/// stands (its light, and the same in words), and whether it is this
/// computer's own server (which isn't removed).
#[derive(Clone, Debug, PartialEq)]
pub struct HostRow {
    pub sessions: Option<usize>,
    pub forwards: usize,
    pub key: String,
    pub name: String,
    /// Its address; "Local" for this computer's own server; empty where
    /// its name *is* its address (a host given no name), not said twice.
    pub address: String,
    pub light: Light,
    pub state: String,
    /// What went wrong, where something did: said whole under the list
    /// for the host chosen (its row says "Failed").
    pub trouble: Option<String>,
    pub local: bool,
    /// Whether Connect has something to do: it isn't connected, nor on
    /// its way.
    pub connects: bool,
    /// Whether the same button is Disconnect: for a host connected, or
    /// on its way. (This computer's own server too, where it is grey:
    /// connected, and that isn't to be changed. A grey Connect there
    /// said the opposite: Opus's review, 2026-11-23.)
    pub disconnects: bool,
    /// Whether its server can be looked after from here (the Server
    /// window): a host reached over SSH as an account.
    pub managed: bool,
    /// What the line under the buttons says of it when it is the one
    /// chosen ([`host_line`]).
    pub line: String,
}

/// What is said under the word for how the chosen host stands (the
/// pane's Hosts, in Preferences), where nothing went wrong with it
/// (then its trouble is said there): what that state means for its
/// sessions and its ports, and what a greyed button doesn't say for
/// itself.
///
/// One pattern in every state (its third review, when it was the line
/// under the Hosts window's list: five states read as five voices):
/// short sentences, its sessions and then its ports. Not the state's
/// own word again, which is right over it, nor the address, which the
/// host's field has. Nothing while it is only being connected to.
pub fn host_line(conn: &HostConnState, local: bool, waits_for_agent: bool, sessions: usize, forwards: usize) -> String {
    use olo_kit::words::{count, tr};
    let sentences = |parts: &[&str]| parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" ");
    let waiting = match forwards {
        0 => String::new(),
        n => count(n as u64, "1 forwarded port is waiting.", "{n} forwarded ports are waiting."),
    };
    match conn {
        _ if local => tr("Rex’s own server. It can’t be disconnected or removed.").into(),
        HostConnState::Connected => {
            let forwarded = match forwards {
                0 => String::new(),
                n => count(n as u64, "1 port forwarded here.", "{n} ports forwarded here."),
            };
            sentences(&[&count(sessions as u64, "1 session there.", "{n} sessions there."), &forwarded])
        }
        HostConnState::Connecting if waits_for_agent => tr("Your key agent is asking you about this sign-in.").into(),
        HostConnState::Connecting => waiting,
        HostConnState::Reconnecting { last_error, .. } => sentences(&[&sentence(last_error), &waiting]),
        HostConnState::Disconnected => sentences(&[tr("Sessions there keep running."), &waiting]),
        // (Said as its trouble.)
        HostConnState::Error(_) => String::new(),
    }
}

/// An error's words as a sentence: begun with a capital, ended with a
/// stop.
fn sentence(words: &str) -> String {
    let words = words.trim();
    let mut out: String = words.chars().take(1).flat_map(char::to_uppercase).chain(words.chars().skip(1)).collect();
    if !out.ends_with(['.', '!', '?', '…']) {
        out.push('.');
    }
    out
}

/// A host's address as its row says it: without `ssh://`, which every
/// one would begin with ("you@build.example" beside "nas.ts.net");
/// another scheme is kept.
pub fn address_said(endpoint: &str) -> &str {
    endpoint.strip_prefix("ssh://").unwrap_or(endpoint)
}

/// The hosts Rex knows, in their order, as the Hosts window lists them.
/// Whether Connect has something to do for a host standing so.
fn connects(conn: &HostConnState) -> bool {
    matches!(conn, HostConnState::Disconnected | HostConnState::Error(_) | HostConnState::Reconnecting { .. })
}

/// Whether the button is Disconnect: connected, or on its way (to stop
/// it). (One being connected to again after a failure has Connect,
/// which tries now.)
fn disconnects(conn: &HostConnState) -> bool {
    matches!(conn, HostConnState::Connected | HostConnState::Connecting)
}

/// How a forward stands, as its row says it. One that isn't up goes by
/// its host, in the host's own light: "Waiting for host" while the host
/// isn't connected (grey for one let go of, never connected or failed;
/// amber for one being connected to), "Reconnecting…" only where the
/// host's row says so too, or the host is back and the forward is being
/// made again. Never one word on a host and another on its port (Opus's
/// fourth review, 2026-11-23: a host Connecting…, its port
/// Reconnecting…, the line under them "is waiting").
fn forward_said(state: &crate::hub::ForwardState, host: Option<&HostConnState>) -> (Light, &'static str, Option<String>) {
    match (state, host) {
        (crate::hub::ForwardState::Active, _) => (Light::On, "Forwarded", None),
        (crate::hub::ForwardState::Failed(why), _) => (Light::Down, "Failed", Some(why.clone())),
        (crate::hub::ForwardState::Waiting, Some(HostConnState::Connecting)) => (Light::Waiting, "Waiting for host", None),
        (crate::hub::ForwardState::Waiting, Some(HostConnState::Disconnected | HostConnState::Error(_)) | None) => (Light::Off, "Waiting for host", None),
        (crate::hub::ForwardState::Waiting, Some(HostConnState::Reconnecting { .. } | HostConnState::Connected)) => (Light::Waiting, "Reconnecting…", None),
    }
}

pub fn host_rows(hub: &RexHub, waits_for_agent: &dyn Fn(&str) -> bool) -> Vec<HostRow> {
    let st = hub.state.lock().unwrap_or_else(|e| e.into_inner());
    st.host_order
        .iter()
        .filter_map(|k| st.hosts.get(k))
        .map(|h| {
            let named = !h.label.is_empty() && h.label != h.endpoint_raw;
            let forwards = st.forwards.iter().filter(|f| f.host_key == h.key).count() + demo_forwards().iter().filter(|row| row.3 == h.key).count();
            let sessions = h.session_summaries.len().max(h.sessions.len());
            HostRow {
                sessions: (h.conn_state == HostConnState::Connected).then_some(sessions),
                forwards,
                line: host_line(&h.conn_state, h.is_local, waits_for_agent(&h.endpoint_raw), sessions, forwards),
                key: h.key.clone(),
                name: if h.label.is_empty() { h.endpoint_raw.clone() } else { h.label.clone() },
                // (This computer's own server has no address a person
                // gave: "Local", not the path of a socket.)
                address: if h.is_local {
                    olo_kit::words::tr("Local").into()
                } else if named {
                    address_said(&h.endpoint_raw).to_owned()
                } else {
                    String::new()
                },
                light: light_for(&h.conn_state),
                state: host_state(&h.conn_state, waits_for_agent(&h.endpoint_raw)),
                trouble: match &h.conn_state {
                    HostConnState::Error(why) => Some(why.clone()),
                    _ => None,
                },
                local: h.is_local,
                connects: connects(&h.conn_state),
                disconnects: disconnects(&h.conn_state),
                managed: !h.is_local && matches!(crate::setup::address(&h.endpoint_raw), crate::setup::Address::Ssh(_)),
            }
        })
        .collect()
}

/// What a row of the Hosts window's Ports list is of.
#[derive(Clone, Debug, PartialEq)]
pub enum PortKind {
    /// A port a program in a pane listens on: its host, a session of it
    /// to forward through, and whether it is this computer's (then it
    /// is here already).
    Listening { host_key: String, session_id: String, port: u16, here: bool },
    /// A port forwarded here: the forward, the port here, and whether
    /// it failed to come back (then it is removed, not stopped).
    Forwarded { id: String, local_port: u16, failed: bool },
}

/// A row of the Ports list: a port, the program on it, its host, who made it,
/// whether it is kept, and how it stands (listening there; forwarded here, to which port).
#[derive(Clone, Debug, PartialEq)]
pub struct PortRow {
    pub kind: PortKind,
    /// The port, where it is.
    pub port: String,
    /// The port it is on this computer, which Open opens: a forwarded
    /// port's port here, this computer's own again; none for another
    /// host's that isn't forwarded.
    pub here: String,
    pub program: String,
    pub host: String,
    /// Who made a forward (`You`, `Link`, `Agent`); empty for listening ports.
    pub made: String,
    /// Whether Rex brings this forward back automatically across restarts / reconnects.
    pub kept: bool,
    pub light: Light,
    /// How it stands, in a word, as a host's row says it.
    pub state: String,
    /// Full-sentence help line shown under the Ports buttons when this row is selected.
    pub line: String,
    /// Why a forward couldn't be brought back, where one couldn't.
    pub trouble: Option<String>,
}

/// The ports as the Hosts window lists them: those forwarded here
/// first (they are the person's own doing), then those programs in
/// the panes listen on.
/// The demo's forwards, which it has no hosts to make
/// (`OLO_REX_DEMO_HOSTS=states`, for the window's pictures): a kept forward
/// made by the person, a kept forward made by an agent, and one opened by a link.
fn demo_forwards() -> &'static [(&'static str, &'static str, u16, &'static str, &'static str, bool, Light, &'static str, &'static str)] {
    static DEMO: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *DEMO.get_or_init(|| std::env::var("OLO_REX_DEMO_HOSTS").ok().as_deref() == Some("states")) {
        &[
            ("demo-1", "5432", 49152, "dev-box", "You", true, Light::On, "Forwarded", "Forwarded by you. Rex sets it up again when it restarts; Stop removes it."),
            ("demo-2", "8080", 8080, "build", "Agent", true, Light::Waiting, "Waiting for host", "Made with olo forward. Rex sets it up again when it restarts; Stop removes it."),
            ("demo-3", "9090", 49154, "nas", "Link", false, Light::Off, "Waiting for host", "Opened from a link. Ends when you stop it or Rex closes."),
        ]
    } else {
        &[]
    }
}

fn forward_help_line(made: crate::forwards::Made, kept: bool) -> String {
    match (made, kept) {
        (crate::forwards::Made::Person, true) => olo_kit::words::tr("Forwarded by you. Rex sets it up again when it restarts; Stop removes it.").into(),
        (crate::forwards::Made::Person, false) => olo_kit::words::tr("Forwarded by you. Ends when you stop it or Rex closes.").into(),
        (crate::forwards::Made::Agent, true) => olo_kit::words::tr("Made with olo forward. Rex sets it up again when it restarts; Stop removes it.").into(),
        (crate::forwards::Made::Agent, false) => olo_kit::words::tr("Made with olo forward. Ends when its session closes.").into(),
        (crate::forwards::Made::Link, true) => olo_kit::words::tr("Opened from a link. Rex sets it up again when it restarts; Stop removes it.").into(),
        (crate::forwards::Made::Link, false) => olo_kit::words::tr("Opened from a link. Ends when you stop it or Rex closes.").into(),
    }
}

pub fn port_rows(hub: &RexHub) -> Vec<PortRow> {
    let st = hub.state.lock().unwrap_or_else(|e| e.into_inner());
    let label = |key: &str| st.hosts.get(key).map(|h| h.label.clone()).unwrap_or_else(|| key.to_owned());
    // (Each with where it goes: its host's place in the Hosts list over
    // it, then its number; a port forwarded before one only listened
    // on.)
    let place = |key: &str| st.host_order.iter().position(|k| k == key).unwrap_or(usize::MAX);
    let mut rows: Vec<((usize, u16, u8), PortRow)> = Vec::new();
    for f in &st.forwards {
        let local_port = f.local_addr.port();
        let (light, state, trouble) = forward_said(&f.state, st.hosts.get(&f.host_key).map(|h| &h.conn_state));
        rows.push((
            (place(&f.host_key), f.remote_port, 0),
            PortRow {
                kind: PortKind::Forwarded { id: f.id.clone(), local_port, failed: trouble.is_some() },
                port: f.remote_port.to_string(),
                here: local_port.to_string(),
                program: String::new(),
                host: label(&f.host_key),
                made: olo_kit::words::tr(f.made.short()).into(),
                kept: f.kept,
                light,
                state: olo_kit::words::tr(state).into(),
                line: forward_help_line(f.made, f.kept),
                trouble,
            },
        ));
    }
    // Kept forwards not yet live in `st.forwards` (host disconnected on Rex
    // start, no session yet, or failed to bind).
    for kf in &st.kept_forwards {
        let already_active = st
            .forwards
            .iter()
            .any(|af| kf.host == af.host_key && kf.remote_host == af.remote_host && kf.remote_port == af.remote_port && (kf.local_port == 0 || kf.local_port == af.local_addr.port()));
        if already_active {
            continue;
        }
        let err_key = (kf.host.clone(), kf.remote_host.clone(), kf.remote_port, kf.local_port);
        let err = st.kept_forward_errors.get(&err_key).cloned();
        let host_conn = st.hosts.get(&kf.host).map(|h| &h.conn_state);
        let (light, base_state, trouble) = match err {
            Some(why) => (Light::Down, "Failed", Some(why)),
            None => match host_conn {
                Some(HostConnState::Connecting | HostConnState::Reconnecting { .. } | HostConnState::Connected) => (Light::Waiting, "Waiting for host", None),
                _ => (Light::Off, "Waiting for host", None),
            },
        };
        let made = match kf.made {
            olo_protocol::RexForwardMaker::Person => crate::forwards::Made::Person,
            olo_protocol::RexForwardMaker::Agent => crate::forwards::Made::Agent,
        };
        rows.push((
            (place(&kf.host), kf.remote_port, 0),
            PortRow {
                kind: PortKind::Forwarded { id: crate::hub::kept_forward_id(kf), local_port: kf.local_port, failed: trouble.is_some() },
                port: kf.remote_port.to_string(),
                here: if kf.local_port > 0 { kf.local_port.to_string() } else { String::new() },
                program: String::new(),
                host: label(&kf.host),
                made: olo_kit::words::tr(made.short()).into(),
                kept: true,
                light,
                state: olo_kit::words::tr(base_state).into(),
                line: forward_help_line(made, true),
                trouble,
            },
        ));
    }
    for (bk, br) in &st.blocks {
        let g = br.lock().unwrap_or_else(|e| e.into_inner());
        let program = g.process.as_ref().and_then(|p| p.foreground.as_ref().or(p.child.as_ref())).map(|p| p.name.clone()).unwrap_or_default();
        let here = st.hosts.get(&bk.host_key).is_some_and(|h| h.is_local);
        let host_name = label(&bk.host_key);
        let line = if here {
            olo_kit::words::tr("Listening on this computer. Open reaches it in your browser.").into()
        } else {
            olo_kit::tr!("Listening on {}. Open forwards it here and opens it.", host_name).to_string()
        };
        for pe in &g.ports.ports {
            rows.push((
                (place(&bk.host_key), pe.port, 1),
                PortRow {
                    kind: PortKind::Listening { host_key: bk.host_key.clone(), session_id: bk.session_id.clone(), port: pe.port, here },
                    port: pe.port.to_string(),
                    here: if here { pe.port.to_string() } else { String::new() },
                    program: program.clone(),
                    host: host_name.clone(),
                    made: String::new(),
                    kept: false,
                    // (Working: green, as a connected host. Grey is for off.)
                    light: Light::On,
                    state: olo_kit::words::tr("Listening").into(),
                    line: line.clone(),
                    trouble: None,
                },
            ));
        }
    }
    for &(id, port, local_port, host, made, kept, light, state, line) in demo_forwards() {
        rows.push((
            (place(host), port.parse().unwrap_or(0), 0),
            PortRow {
                kind: PortKind::Forwarded { id: id.to_owned(), local_port, failed: false },
                port: port.to_owned(),
                here: local_port.to_string(),
                program: String::new(),
                host: host.to_owned(),
                made: olo_kit::words::tr(made).into(),
                kept,
                light,
                state: olo_kit::words::tr(state).into(),
                line: olo_kit::words::tr(line).into(),
                trouble: None,
            },
        ));
    }
    // (An order that holds from one look to the next, the panes being
    // kept in a map, and that is the Hosts list's own: this computer's
    // ports first, then each host's as the hosts stand, by number. They
    // were those forwarded, then those listened on, and the list read
    // as unsorted: 5432, 8080, 9090, 3000. Opus's fourth review.)
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.into_iter().map(|(_, row)| row).collect()
}

/// Where reaching this computer's server from elsewhere stands, as its
/// page of Preferences shows it (`olo_rex_manage::Step`).
pub fn step_of(status: Option<&olo_rex_client::TailscaleStatus>) -> olo_rex_manage::Step {
    use olo_rex_manage::Step;
    let Some(s) = status else { return Step::Off };
    match s.state.as_str() {
        "needs_login" => Step::SignIn(crate::tailscale::login_link(s).map(str::to_owned)),
        "running" | "connected" => {
            s.https.as_ref().and_then(|h| h.url.clone()).or_else(|| s.dns_name.as_ref().filter(|d| !d.is_empty()).map(|d| format!("https://{}", d.trim_end_matches('.')))).map_or(Step::Off, Step::Pair)
        }
        _ => Step::Off,
    }
}

fn build_info(version: &olo_rex_client::ServerVersion) -> String {
    let mut parts = Vec::new();
    if !version.platform.is_empty() {
        parts.push(version.platform.as_str());
    }
    if !version.build_date.is_empty() {
        parts.push(version.build_date.as_str());
    }
    if version.dirty {
        parts.push("modified source");
    }
    parts.join(" · ")
}

/// How the SSH agent stands, in a line (Diagnostics).
fn agent_line(agent: &AgentStatus) -> String {
    if agent.reachable {
        olo_kit::tr!("{} keys, at {}", agent.key_count, agent.socket_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default())
    } else {
        // (With no socket at all, the client's own words only say the label again.)
        agent.error.clone().filter(|_| agent.socket_path.is_some()).unwrap_or_else(|| olo_kit::words::tr("None found").into())
    }
}

/// What the app and this computer's own server are, for Diagnostics:
/// a label and what it says, a row each, then the two texts that are
/// copied whole (the version's, and everything).
pub fn diagnostics_rows(hub: &RexHub, agent: &AgentStatus) -> (Vec<(&'static str, String)>, String, String) {
    let (blocks_n, res_bytes, img_bytes) = hub.total_vt_memory();
    let st = hub.state.lock().unwrap_or_else(|e| e.into_inner());
    let local = st.hosts.get("local");
    let ver = local.and_then(|h| h.server_version.as_ref()).map(|v| format!("{} (commit {}, API rev {})", v.version, v.commit, v.api_revision)).unwrap_or_else(|| "Disconnected".to_owned());
    let status = local.and_then(|h| h.server_status.as_ref());
    let pid_val = status.map(|s| format!("PID {}", s.pid)).unwrap_or_else(|| "—".to_owned());
    let inst_val = status.map(|s| s.instance_id.clone()).unwrap_or_else(|| "—".to_owned());
    let sess_val = status.map(|s| format!("{} on this server", s.session_count)).unwrap_or_else(|| "0 on this server".to_owned());
    let hosts_val = format!("{} configured", st.hosts.len());
    let listeners = status.and_then(|s| s.listeners.as_ref()).map(|ls| ls.iter().map(|l| l.endpoint.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_else(|| "None".to_owned());
    let vt_val = format!("libghostty-vt ({blocks_n} live panes)");
    let mem_val = format!("{:.1} MiB of resident grid pages", res_bytes as f64 / (1024.0 * 1024.0));
    let img_val = if img_bytes == 0 { "None".to_owned() } else { format!("{:.1} MiB", img_bytes as f64 / (1024.0 * 1024.0)) };
    let mut ver_copy = format!("Olo Rex Client {}\nRex server {ver}", env!("CARGO_PKG_VERSION"));
    if let Some(version) = local.and_then(|h| h.server_version.as_ref()) {
        let build = build_info(version);
        if !build.is_empty() {
            ver_copy.push('\n');
            ver_copy.push_str(&build);
        }
    }
    let agent_val = agent_line(agent);
    let dbg_copy = format!(
        "{ver_copy}\nProcess: {pid_val}\nInstance: {inst_val}\nSessions: {sess_val}\nHosts: {hosts_val}\nListeners: {listeners}\nSSH agent: {agent_val}\nVT engine: {vt_val}\nMemory: {mem_val}\nKitty images: {img_val}"
    );
    (
        vec![
            ("Server:", ver),
            ("Process:", pid_val),
            ("Instance:", inst_val),
            ("Sessions:", sess_val),
            ("Hosts:", hosts_val),
            ("Listeners:", listeners),
            ("SSH agent:", agent_val),
            ("VT engine:", vt_val),
            ("Memory:", mem_val),
            ("Kitty images:", img_val),
        ],
        ver_copy,
        dbg_copy,
    )
}

#[derive(Debug, Clone)]
pub enum AskpassRequest {
    ConfirmHostKey { host: String, port: u16, fingerprint: String, key_type: String, changed: bool },
    Secret { title: String, prompt: String, echo: bool },
}

#[derive(Debug, Clone)]
pub enum AskpassReply {
    Confirm(bool),
    Secret(Option<String>),
}

pub struct OloAskpass {
    /// One question at a time: whoever asks holds this until answered.
    turn: Mutex<()>,
    pending: Mutex<Option<(AskpassRequest, Option<AskpassReply>)>>,
    cv: Condvar,
    on_request: Arc<dyn Fn() + Send + Sync>,
    /// The hosts whose connection waits for the key agent to sign
    /// (`waiting_for_agent`), and what to do when that changes.
    agent_waits: Mutex<Vec<String>>,
    on_change: Arc<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for OloAskpass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OloAskpass").finish_non_exhaustive()
    }
}

impl OloAskpass {
    /// `on_request`: a question waits to be shown. `on_change`: which
    /// hosts wait for the key agent changed.
    pub fn new(on_request: impl Fn() + Send + Sync + 'static, on_change: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { turn: Mutex::new(()), pending: Mutex::new(None), cv: Condvar::new(), on_request: Arc::new(on_request), agent_waits: Mutex::new(Vec::new()), on_change: Arc::new(on_change) })
    }

    /// Whether the connection to `host` (a name or an address, as its
    /// endpoint has it) is waiting for the key agent to sign.
    pub fn waits_for_agent(&self, endpoint: &str) -> bool {
        self.agent_waits.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|host| endpoint.contains(host.as_str()))
    }

    pub fn current_request(&self) -> Option<AskpassRequest> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(_, rep)| rep.is_none()).map(|(req, _)| req.clone())
    }

    pub fn answer(&self, reply: AskpassReply) {
        let mut g = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, slot)) = g.as_mut() {
            *slot = Some(reply);
            self.cv.notify_all();
        }
    }

    /// One question, and its own answer. Two hosts connecting at once
    /// each ask about their key: the second waits for the first to be
    /// answered. (There was one slot and no turn: the second question
    /// replaced the first, and the answer to it went to whichever of
    /// the two woke first, so "Trust" said of one host's key could
    /// trust the other's, which the person never saw.)
    fn ask(&self, req: AskpassRequest) -> AskpassReply {
        let _turn = self.turn.lock().unwrap_or_else(|e| e.into_inner());
        let mut g = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        *g = Some((req, None));
        drop(g);
        (self.on_request)();
        let mut g = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some((_, Some(rep))) = g.as_ref() {
                let out = rep.clone();
                *g = None;
                return out;
            }
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl SshAskpass for OloAskpass {
    fn confirm_host_key(&self, host: &str, port: u16, fingerprint: &str, key_type: &str, changed: bool) -> bool {
        match self.ask(AskpassRequest::ConfirmHostKey { host: host.to_owned(), port, fingerprint: fingerprint.to_owned(), key_type: key_type.to_owned(), changed }) {
            AskpassReply::Confirm(ok) => ok,
            _ => false,
        }
    }

    fn prompt_secret(&self, title: &str, prompt: &str, echo: bool) -> Option<Zeroizing<String>> {
        match self.ask(AskpassRequest::Secret { title: title.to_owned(), prompt: prompt.to_owned(), echo }) {
            AskpassReply::Secret(Some(s)) => Some(Zeroizing::new(s)),
            _ => None,
        }
    }

    fn waiting_for_agent(&self, host: &str, waiting: bool) {
        {
            let mut waits = self.agent_waits.lock().unwrap_or_else(|e| e.into_inner());
            waits.retain(|h| h != host);
            if waiting {
                waits.push(host.to_owned());
            }
        }
        (self.on_change)();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_hosts_row_says_how_it_stands() {
        use super::host_state;
        use crate::hub::HostConnState;
        use olo_rex_panels::parts::list_rows;
        assert_eq!(host_state(&HostConnState::Connected, false), "Connected");
        assert_eq!(host_state(&HostConnState::Connecting, false), "Connecting…");
        // Waiting on the person's key agent is said, not "Connecting…" for ever.
        assert_eq!(host_state(&HostConnState::Connecting, true), "Waiting for your key agent…");
        assert_eq!(host_state(&HostConnState::Reconnecting { attempt: 3, last_error: "x".into() }, false), "Reconnecting (try 3)…");
        // An error is a state in a word: its own words are the row's trouble.
        assert_eq!(host_state(&HostConnState::Error("No route to host".into()), false), "Failed");
        // An address without the scheme every one would begin with.
        assert_eq!(super::address_said("ssh://you@build.example:2222"), "you@build.example:2222");
        assert_eq!(super::address_said("nas.ts.net"), "nas.ts.net");
        assert_eq!(super::address_said("unix:///run/rex.sock"), "unix:///run/rex.sock");
        // All of a few hosts, never fewer rows than its least, eight at most.
        assert_eq!((list_rows(1, 5), list_rows(6, 5), list_rows(20, 5), list_rows(0, 4)), (5, 6, 8, 4));
    }

    #[test]
    fn the_one_button_is_connect_or_disconnect_never_both() {
        use super::{connects, disconnects};
        use crate::hub::HostConnState;
        let all = [
            HostConnState::Connected,
            HostConnState::Connecting,
            HostConnState::Disconnected,
            HostConnState::Error("no route".into()),
            HostConnState::Reconnecting { attempt: 2, last_error: "closed".into() },
        ];
        for conn in &all {
            assert!(connects(conn) != disconnects(conn), "{conn:?}: one of the two");
        }
        assert!(disconnects(&HostConnState::Connected) && disconnects(&HostConnState::Connecting));
        assert!(connects(&HostConnState::Disconnected) && connects(&all[4]));
    }

    #[test]
    fn the_line_under_a_hosts_state_says_what_it_means_for_its_sessions_and_ports() {
        use super::host_line;
        use crate::hub::HostConnState;
        let far = |conn: &HostConnState, sessions, forwards| host_line(conn, false, false, sessions, forwards);
        // (Its sessions, then its ports; never the state's own word, which is over it.)
        assert_eq!(far(&HostConnState::Connected, 1, 0), "1 session there.");
        assert_eq!(far(&HostConnState::Connected, 3, 2), "3 sessions there. 2 ports forwarded here.");
        assert_eq!(far(&HostConnState::Connecting, 0, 0), "");
        assert_eq!(far(&HostConnState::Connecting, 0, 1), "1 forwarded port is waiting.");
        assert_eq!(host_line(&HostConnState::Connecting, false, true, 0, 0), "Your key agent is asking you about this sign-in.");
        assert_eq!(far(&HostConnState::Reconnecting { attempt: 2, last_error: "connection closed".into() }, 0, 1), "Connection closed. 1 forwarded port is waiting.");
        assert_eq!(far(&HostConnState::Disconnected, 0, 2), "Sessions there keep running. 2 forwarded ports are waiting.");
        assert_eq!(far(&HostConnState::Disconnected, 0, 0), "Sessions there keep running.");
        // (This computer's own, however it stands; a failure's own words are said in the line's place.)
        assert_eq!(host_line(&HostConnState::Connected, true, false, 2, 0), "Rex’s own server. It can’t be disconnected or removed.");
        assert_eq!(far(&HostConnState::Error("no route".into()), 0, 0), "");
    }

    #[test]
    fn a_forward_of_a_host_let_go_of_waits_and_is_not_said_to_reconnect() {
        use super::{Light, forward_said};
        use crate::hub::{ForwardState, HostConnState};
        assert_eq!(forward_said(&ForwardState::Waiting, Some(&HostConnState::Disconnected)), (Light::Off, "Waiting for host", None));
        assert_eq!(forward_said(&ForwardState::Waiting, Some(&HostConnState::Error("no route".into()))), (Light::Off, "Waiting for host", None));
        // (Its host's word and light: amber with a host being connected to.)
        assert_eq!(forward_said(&ForwardState::Waiting, Some(&HostConnState::Connecting)), (Light::Waiting, "Waiting for host", None));
        let lost = HostConnState::Reconnecting { attempt: 1, last_error: "closed".into() };
        assert_eq!(forward_said(&ForwardState::Waiting, Some(&lost)), (Light::Waiting, "Reconnecting…", None));
        assert_eq!(forward_said(&ForwardState::Waiting, Some(&HostConnState::Connected)).1, "Reconnecting…");
        assert_eq!(forward_said(&ForwardState::Active, Some(&HostConnState::Connected)), (Light::On, "Forwarded", None));
    }

    #[test]
    fn red_is_for_what_went_wrong() {
        use super::{Light, light_for};
        use crate::hub::HostConnState;
        // A host never connected to, or disconnected from, is off: the
        // red light is an error's alone.
        assert_eq!(light_for(&HostConnState::Connected), Light::On);
        assert_eq!(light_for(&HostConnState::Connecting), Light::Waiting);
        assert_eq!(light_for(&HostConnState::Disconnected), Light::Off);
        assert_eq!(light_for(&HostConnState::Error("no route".into())), Light::Down);
    }

    #[test]
    fn diagnostics_use_the_real_build_fields() {
        let v = serde_json::from_value(serde_json::json!({"rex_version":"1.2","platform":"linux_amd64","built_at":"fixture-date","dirty":true})).unwrap();
        assert_eq!(super::build_info(&v), "linux_amd64 · fixture-date · modified source");
    }

    use olo_rex_client::{TailscaleHttps, TailscaleStatus};

    use olo_rex_manage::Step;

    use super::step_of;

    /// Two hosts ask about their keys at once: each question is shown
    /// in turn and gets the answer given to it, never the other's.
    #[test]
    fn each_question_gets_its_own_answer() {
        use super::{AskpassReply, AskpassRequest, OloAskpass};
        use olo_rex_client::SshAskpass as _;
        let ui = OloAskpass::new(|| {}, || {});
        let ask = |host: &'static str| {
            let ui = ui.clone();
            std::thread::spawn(move || ui.confirm_host_key(host, 22, "SHA256:fixture", "ssh-ed25519", false))
        };
        let (a, b) = (ask("trusted.example"), ask("refused.example"));
        let mut answered = Vec::new();
        for _ in 0..2 {
            // Wait for a question to be shown, then answer by what it asks.
            let host = loop {
                match ui.current_request() {
                    Some(AskpassRequest::ConfirmHostKey { host, .. }) if !answered.contains(&host) => break host,
                    _ => std::thread::sleep(std::time::Duration::from_millis(5)),
                }
            };
            ui.answer(AskpassReply::Confirm(host == "trusted.example"));
            answered.push(host);
        }
        assert!(a.join().unwrap(), "the host the person trusted");
        assert!(!b.join().unwrap(), "the host the person refused is not trusted by the other's answer");
        // The key agent's waits, by host.
        ui.waiting_for_agent("build.example", true);
        assert!(ui.waits_for_agent("ssh://dev@build.example") && !ui.waits_for_agent("ssh://dev@other.example"));
        ui.waiting_for_agent("build.example", false);
        assert!(!ui.waits_for_agent("ssh://dev@build.example"));
    }

    /// What Remote Access offers (in Preferences) at each state of the
    /// server's Tailscale: nothing to scan while it is off, starting or
    /// unknown; the sign-in page once the server has given its link
    /// (and a way to ask for it before); the address to pair with once
    /// it is on, the HTTPS one where the server has it.
    #[test]
    fn the_step_follows_the_servers_tailscale() {
        let state = |state: &str| TailscaleStatus { state: state.into(), ..Default::default() };
        assert_eq!(step_of(None), Step::Off);
        for off in ["disabled", "stopped", "starting", "stopping", "something-new"] {
            assert_eq!(step_of(Some(&state(off))), Step::Off, "{off}");
        }
        assert_eq!(step_of(Some(&state("needs_login"))), Step::SignIn(None));
        let asked = TailscaleStatus { auth_url: Some("https://login.example/a/1".into()), ..state("needs_login") };
        assert_eq!(step_of(Some(&asked)), Step::SignIn(Some("https://login.example/a/1".into())));
        assert_eq!(step_of(Some(&asked)).code(), Some("https://login.example/a/1"));
        // (A link that isn't one is not offered, nor drawn as a code.)
        let odd = TailscaleStatus { auth_url: Some("javascript:alert(1)".into()), ..state("needs_login") };
        assert_eq!(step_of(Some(&odd)), Step::SignIn(None));
        let named = TailscaleStatus { dns_name: Some("studio.example.ts.net.".into()), ..state("running") };
        assert_eq!(step_of(Some(&named)), Step::Pair("https://studio.example.ts.net".into()));
        let served = TailscaleStatus { https: Some(TailscaleHttps { url: Some("https://studio.example.ts.net:8443".into()), ..Default::default() }), ..named.clone() };
        assert_eq!(step_of(Some(&served)).code(), Some("https://studio.example.ts.net:8443"));
        // On, but the server hasn't said where yet: nothing to scan.
        assert_eq!(step_of(Some(&state("running"))), Step::Off);
        assert_eq!(Step::Off.code(), None);
    }
}

/// Width of the desktop command approval sheet (`olo run`).
pub const RUN_APPROVE_WIDTH: f32 = 452.0;

/// One displayed line inside the `olo run` command well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedLine {
    /// Verbatim slice of the command (no synthetic spaces or trailing `\`).
    pub text: String,
    /// True when this line wrapped in the middle of one simple command (draws
    /// a dim `↩` in the right inset). False after shell separators (`&&`, `||`,
    /// `|`, `;`) and real newlines, where breaking reads naturally.
    pub mid_wrap: bool,
    /// True when this line continues a mid-command wrap (indented in layout by
    /// 2 mono cells so wrapped arguments never look like a separate command).
    pub indented: bool,
}

/// Soft-wrap a command for the approval well without adding any synthetic
/// characters: breaks after shell separators (`&&`, `||`, `|`, `;`) start the
/// next line at column 0 with no `↩`; wraps inside a single command set
/// `mid_wrap = true` on the wrapped line and `indented = true` on its
/// continuation (laid out 2 character cells right without inserting spaces).
pub fn wrap_run_command(cmd: &str, max_cols: usize) -> Vec<WrappedLine> {
    let max_cols = max_cols.max(12);
    let mut out = Vec::new();
    for raw_line in cmd.split('\n') {
        let mut rest = raw_line;
        let mut indented = false;
        loop {
            let eff_cols = if indented { max_cols.saturating_sub(2).max(10) } else { max_cols };
            let chars: Vec<(usize, char)> = rest.char_indices().collect();
            if chars.len() <= eff_cols {
                out.push(WrappedLine { text: rest.to_owned(), mid_wrap: false, indented });
                break;
            }
            let limit = chars[eff_cols].0;
            let slice = &rest[..limit];
            let min_byte = chars[eff_cols / 3].0;
            // 1. Prefer breaking right after shell separators (`&& `, `|| `, `| `, `; `):
            //    a newline there means the same to the shell, so no `↩` and column 0 next.
            let sep_split = [" && ", " || ", " | ", "; "].into_iter().filter_map(|sep| slice.rfind(sep).map(|i| i + sep.len())).filter(|&i| i >= min_byte && i <= limit).max();
            if let Some(split_at) = sep_split {
                out.push(WrappedLine { text: rest[..split_at].trim_end_matches(' ').to_owned(), mid_wrap: false, indented });
                rest = &rest[split_at..];
                indented = false;
                continue;
            }
            // 2. Wrap inside a single command: mark with `↩` and indent continuation in layout.
            let split_at = slice.rfind(' ').map(|i| i + 1).filter(|&i| i >= min_byte && i <= limit).unwrap_or(limit);
            out.push(WrappedLine { text: rest[..split_at].to_owned(), mid_wrap: true, indented });
            rest = &rest[split_at..];
            indented = true;
        }
    }
    if out.is_empty() {
        out.push(WrappedLine { text: String::new(), mid_wrap: false, indented: false });
    }
    out
}

/// Elide the middle of a path by whole directory segments (`~/src/olo/apps/…/scripts`)
/// to fit `max_width`, keeping start and leaf directories intact so the folder
/// where a command runs is never ambiguous.
fn middle_elide_mono(g: &olo_kit::Painter, text: &str, font_size: f32, font: &olo_kit::Font, max_width: olo_kit::Pixels) -> SharedString {
    let measure = |s: &str| {
        let run = olo_kit::TextRun { len: s.len(), font: font.clone(), color: olo_kit::black(), background_color: None, underline: None, strikethrough: None, size: None };
        g.text_system().shape_line(s.to_owned().into(), px(font_size), &[run], None).width
    };
    if measure(text) <= max_width {
        return text.to_owned().into();
    }
    // Split into directory segments while preserving leading `~/` or `/`.
    let (prefix, body) = if let Some(rest) = text.strip_prefix("~/") {
        ("~/", rest)
    } else if let Some(rest) = text.strip_prefix('/') {
        ("/", rest)
    } else {
        ("", text)
    };
    let segs: Vec<&str> = body.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() >= 3 {
        // Start from prefix + first + /…/ + last, then add trailing segments first
        // (then leading segments) while the whole string fits.
        let build = |left_n: usize, right_n: usize| -> String {
            let mut s = String::from(prefix);
            if left_n > 0 {
                s.push_str(&segs[..left_n].join("/"));
                s.push('/');
            }
            s.push('…');
            if right_n > 0 {
                s.push('/');
                s.push_str(&segs[segs.len() - right_n..].join("/"));
            }
            s
        };
        let mut left_n = 1usize;
        let mut right_n = 1usize;
        if measure(&build(left_n, right_n)) <= max_width {
            // Greedily add back trailing directories first, then leading directories.
            while left_n + right_n + 1 < segs.len() {
                if measure(&build(left_n, right_n + 1)) <= max_width {
                    right_n += 1;
                } else {
                    break;
                }
            }
            while left_n + right_n + 1 < segs.len() {
                if measure(&build(left_n + 1, right_n)) <= max_width {
                    left_n += 1;
                } else {
                    break;
                }
            }
            return build(left_n, right_n).into();
        }
        // Try `prefix + …/last` if even `first` didn't fit.
        let minimal = build(0, 1);
        if measure(&minimal) <= max_width {
            return minimal.into();
        }
    }
    // Fallback for a single very long segment with no directory separators.
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 5 {
        return text.to_owned().into();
    }
    let mut lo = 2usize;
    let mut hi = chars.len() - 1;
    let mut best = "…".to_owned();
    while lo <= hi {
        let keep = (lo + hi) / 2;
        let left_n = (keep * 2 / 5).max(2);
        let right_n = keep.saturating_sub(left_n).max(2);
        if left_n + right_n >= chars.len() {
            hi = keep.saturating_sub(1);
            continue;
        }
        let candidate: String = chars[..left_n].iter().chain(std::iter::once(&'…')).chain(&chars[chars.len() - right_n..]).collect();
        if measure(&candidate) <= max_width {
            best = candidate;
            lo = keep + 1;
        } else {
            if keep == 0 {
                break;
            }
            hi = keep - 1;
        }
    }
    best.into()
}

/// Host sentence with the host name in bold so the changing part stands out
/// immediately (`A session on **dev-box** wants to run this command:`).
fn render_host_line(host: &str, content_w: f32) -> Element {
    let prefix: String = olo_kit::words::tr("A session on ").to_owned();
    let suffix: String = olo_kit::words::tr(" wants to run this command:").to_owned();
    let host_owned = host.to_owned();
    let regular = style::ui_font(olo_kit::FontWeight::NORMAL);
    let bold = style::ui_font(olo_kit::FontWeight::BOLD);
    let total_w = f32::from(style::text_width(prefix.clone(), style::PLAIN_SIZE, regular.clone()))
        + f32::from(style::text_width(host_owned.clone(), style::PLAIN_SIZE, bold.clone()))
        + f32::from(style::text_width(suffix.clone(), style::PLAIN_SIZE, regular));
    let two_lines = total_w > content_w;
    let height = if two_lines { 2.0 * 18.0 } else { m::LABEL_ROW };
    let key = style::key(("run-host-line", &host_owned, two_lines));
    canvas(move |g, b| {
        let p = theme::palette();
        let ink = style::c(p.panel_text);
        let reg = |len: usize| olo_kit::TextRun { len, font: style::ui_font(olo_kit::FontWeight::NORMAL), color: ink, background_color: None, underline: None, strikethrough: None, size: None };
        let bld = |len: usize| olo_kit::TextRun { len, font: style::ui_font(olo_kit::FontWeight::BOLD), color: ink, background_color: None, underline: None, strikethrough: None, size: None };
        let full: SharedString = format!("{prefix}{host_owned}{suffix}").into();
        if !two_lines {
            let runs = [reg(prefix.len()), bld(host_owned.len()), reg(suffix.len())];
            let r = style::label_runs_fit(g, b.left(), b.center().y, style::Align::Left, full.clone(), style::PLAIN_SIZE, &runs, b.size.width);
            g.agent(olo_kit::agent::Node::label(full, r));
        } else {
            let line1: SharedString = format!("{prefix}{host_owned}").into();
            let runs1 = [reg(prefix.len()), bld(host_owned.len())];
            style::label_runs_fit(g, b.left(), b.top() + px(9.0), style::Align::Left, line1, style::PLAIN_SIZE, &runs1, b.size.width);
            let line2: SharedString = suffix.trim_start().to_owned().into();
            let runs2 = [reg(line2.len())];
            style::label_runs_fit(g, b.left(), b.top() + px(27.0), style::Align::Left, line2, style::PLAIN_SIZE, &runs2, b.size.width);
            g.agent(olo_kit::agent::Node::label(full, b));
        }
    })
    .paint_key(key)
    .w_full()
    .h(px(height))
    .into_element()
}

/// Subtle 12 pt fingerprint (or camera) mark in secondary ink for the Touch ID
/// / Face Unlock hint beside the decision buttons, hand-tuned per scale so 1×
/// (11×11 px pixel-grid) and 1.5× (16 px grid) stay razor sharp without smudge.
fn paint_biometric_mark(g: &mut olo_kit::Painter, b: Bounds<olo_kit::Pixels>, finger: bool, ink: olo_kit::Hsla) {
    let s = g.scale_factor();
    let c = b.center();
    if finger {
        if s < 1.25 {
            // 1×: hand-aligned 11×11 device-pixel grid: 3 concentric open arches
            // with 1 px strokes and exact 1 px gaps between ridges.
            let px1 = 1.0 / s;
            let cx = (f32::from(c.x) * s).round() / s;
            let cy = (f32::from(c.y) * s).round() / s;
            let mut dot = |dx: i32, dy: i32, w: i32, h: i32| {
                let r = Bounds { origin: point(px(cx + dx as f32 * px1), px(cy + dy as f32 * px1)), size: size(px(w as f32 * px1), px(h as f32 * px1)) };
                style::fill_rect(g, r, ink);
            };
            // Outer arch (r = 5): top cap + upper corners + side flanks
            dot(-2, -5, 5, 1);
            dot(-4, -4, 2, 1);
            dot(3, -4, 2, 1);
            dot(-5, -3, 1, 7);
            dot(5, -3, 1, 7);
            // Middle arch (r = 3): top cap + side flanks
            dot(-1, -3, 3, 1);
            dot(-2, -2, 1, 1);
            dot(2, -2, 1, 1);
            dot(-3, -1, 1, 6);
            dot(3, -1, 1, 6);
            // Inner core (r = 1): rounded top + vertical ridge
            dot(-1, -1, 3, 1);
            dot(0, 0, 1, 5);
            return;
        }
        if s < 1.85 {
            // 1.5×: exact 1-device-pixel stroke on a 16 px grid with 3 clearly
            // separated concentric arches (2.5 dev px pitch between ridges).
            let stroke = px(1.0 / s);
            let mut pb = olo_kit::PathBuilder::stroke(stroke);
            for (rx, ry, flank_y) in [(4.67f32, 4.67f32, 3.67f32), (2.67, 2.8, 4.2), (1.0, 1.33, 4.33)] {
                let steps = 16;
                for i in 0..=steps {
                    let deg = -180.0 + 180.0 * (i as f32 / steps as f32);
                    let rad = deg.to_radians();
                    let pt = point(c.x + px(rx * rad.cos()), c.y + px(0.2 + ry * rad.sin()));
                    if i == 0 { pb.move_to(pt) } else { pb.line_to(pt) }
                }
                if rx > 1.5 {
                    pb.move_to(point(c.x - px(rx), c.y + px(0.2)));
                    pb.line_to(point(c.x - px(rx), c.y + px(flank_y)));
                    pb.move_to(point(c.x + px(rx), c.y + px(0.2)));
                    pb.line_to(point(c.x + px(rx), c.y + px(flank_y)));
                }
            }
            pb.move_to(point(c.x, c.y - px(0.3)));
            pb.line_to(point(c.x, c.y + px(4.5)));
            if let Ok(path) = pb.build() {
                g.paint_path(path, ink);
            }
            return;
        }
        // 2×+: crisp upright symmetric vector fingerprint arches.
        let stroke = px((style::line_pixels(s) * 1.15) / s);
        let mut pb = olo_kit::PathBuilder::stroke(stroke);
        for (rx, ry, start_deg, end_deg) in [(4.4f32, 4.8f32, -165.0f32, -15.0f32), (2.8, 3.3, -172.0, -8.0), (1.3, 1.8, -175.0, -5.0)] {
            let steps = 16;
            for i in 0..=steps {
                let deg = start_deg + (end_deg - start_deg) * (i as f32 / steps as f32);
                let rad = deg.to_radians();
                let pt = point(c.x + px(rx * rad.cos()), c.y + px(0.4 + ry * rad.sin()));
                if i == 0 { pb.move_to(pt) } else { pb.line_to(pt) }
            }
        }
        pb.move_to(point(c.x - px(4.2), c.y + px(0.2)));
        pb.line_to(point(c.x - px(4.0), c.y + px(3.4)));
        pb.move_to(point(c.x + px(4.2), c.y + px(0.2)));
        pb.line_to(point(c.x + px(4.0), c.y + px(3.4)));
        pb.move_to(point(c.x - px(2.7), c.y + px(0.4)));
        pb.line_to(point(c.x - px(2.4), c.y + px(4.2)));
        pb.move_to(point(c.x + px(2.7), c.y + px(0.4)));
        pb.line_to(point(c.x + px(2.4), c.y + px(4.2)));
        pb.move_to(point(c.x, c.y - px(0.6)));
        pb.line_to(point(c.x, c.y + px(4.5)));
        if let Ok(path) = pb.build() {
            g.paint_path(path, ink);
        }
    } else {
        let stroke = px((style::line_pixels(s) * 1.15) / s);
        let mut pb = olo_kit::PathBuilder::stroke(stroke);
        let steps = 20;
        for i in 0..=steps {
            let rad = (i as f32 / steps as f32) * std::f32::consts::TAU;
            let pt = point(c.x + px(4.2 * rad.cos()), c.y + px(4.2 * rad.sin()));
            if i == 0 { pb.move_to(pt) } else { pb.line_to(pt) }
        }
        for i in 0..=12 {
            let rad = (i as f32 / 12.0) * std::f32::consts::TAU;
            let pt = point(c.x + px(1.5 * rad.cos()), c.y + px(1.5 * rad.sin()));
            if i == 0 { pb.move_to(pt) } else { pb.line_to(pt) }
        }
        if let Ok(path) = pb.build() {
            g.paint_path(path, ink);
        }
    }
}

/// Desktop approval sheet for a host's `olo run [--cwd DIR] -- COMMAND…`:
/// BeOS alert frame + sunken BeOS command well (column-0 soft wraps marked with
/// right-inset `↩`, capped at 6 lines with a real scroll bar) + folder +
/// Touch ID hint inline with the decision buttons.
///
/// Security note: **Deny** is intentionally the default button (and both Return
/// and Escape deny). Unlike `olo-sudo` (where the user typed `sudo` and expects
/// the prompt), an `olo run` request comes from another machine and can appear
/// while the user is typing in a terminal — a stray Return must never run a
/// command on this computer.
pub fn render_run_approve_panel(prompt: Option<crate::bridge_run::RunPrompt>, scroll: &olo_kit::ScrollHandle, on_choice: impl Fn(&bool, &mut WindowCx) + 'static) -> Element {
    use olo_kit::widgets::{ALERT_TEXT_X, AlertFrame, ScrollView, alert_title};

    let Some(prompt) = prompt else {
        return div().p(px(m::WINDOW_INSET)).child(StringView::new("No command waiting for approval.").dim(true));
    };
    let p = theme::palette();
    let content_w = RUN_APPROVE_WIDTH - ALERT_TEXT_X - m::WINDOW_INSET;

    // First estimate with no scroll bar (~46 mono columns); if >6 lines, re-wrap
    // slightly narrower for the 14 pt vertical scroll bar and show it on frame 1.
    let mut lines = wrap_run_command(&prompt.command, 46);
    let needs_scroll = lines.len() > 6;
    if needs_scroll {
        lines = wrap_run_command(&prompt.command, 43);
    }
    let shown_rows = lines.len().clamp(1, 6);
    const WELL_LINE_H: f32 = 18.0;
    const WELL_PAD_Y: f32 = 5.0;
    const WELL_PAD_X: f32 = 10.0;
    const WRAP_INDENT_PX: f32 = 14.0;
    let s = olo_kit::scale_factor();
    let rim = 2.0 * style::line_pixels(s) / s;
    // When scrolling, make the inside 6 pt + 6.5 lines (123 pt) so line 7 is
    // visibly cut through the middle ("more below" — crucial in a security
    // approval prompt), while short commands keep exact symmetric top/bottom padding.
    let well_h = if needs_scroll { 2.0 * rim + 6.0 + 6.5 * WELL_LINE_H } else { 2.0 * rim + 2.0 * WELL_PAD_Y + (shown_rows as f32) * WELL_LINE_H };
    let inner_h = 2.0 * WELL_PAD_Y + (lines.len().max(1) as f32) * WELL_LINE_H;

    let cmd_lines = std::rc::Rc::new(lines);
    let full_cmd: SharedString = prompt.command.clone().into();
    let well_canvas = {
        let lines = cmd_lines.clone();
        let full_cmd = full_cmd.clone();
        let key = style::key(("run-cmd-well", &prompt.id, &prompt.command, needs_scroll));
        canvas(move |g, b| {
            let p = theme::palette();
            let text_ink = style::c(p.document_text);
            let wrap_ink = style::c(olo_theme::readable(olo_theme::mix(p.document_text, p.document_background, 0.50), p.document_background, 3.0));
            let mono = style::mono_font(olo_kit::FontWeight::NORMAL);
            let ui = style::ui_font(olo_kit::FontWeight::NORMAL);
            let font_sz = style::MONO_SIZE - 0.5;
            for (idx, line) in lines.iter().enumerate() {
                let cy = b.top() + px(WELL_PAD_Y + (idx as f32 + 0.5) * WELL_LINE_H);
                let left_inset = WELL_PAD_X + if line.indented { WRAP_INDENT_PX } else { 0.0 };
                let right_reserve = if line.mid_wrap { WELL_PAD_X + 16.0 } else { WELL_PAD_X };
                let text_max_w = (b.size.width - px(left_inset + right_reserve)).max(px(40.0));
                style::label_fit(g, b.left() + px(left_inset), cy, style::Align::Left, line.text.clone(), font_sz, mono.clone(), text_ink, text_max_w);
                if line.mid_wrap {
                    // Inset `↩` by WELL_PAD_X (10 pt) from inner right edge / scrollbar,
                    // matching the text's left inset.
                    style::label(g, b.right() - px(WELL_PAD_X), cy, style::Align::Right, "↩", style::SMALL_SIZE, ui.clone(), wrap_ink);
                }
            }
            g.agent(olo_kit::agent::Node::label(full_cmd.clone(), b));
        })
        .paint_key(key)
        .w_full()
        .h(px(inner_h))
    };
    let well = div().w_full().h(px(well_h)).child(ScrollView::new(scroll).background(p.document_background).vertical(needs_scroll).auto_hide(false).child(well_canvas));

    // Secondary ink at ≥5.5:1 against the panel so labels stay crisp at 1× and in dark mode.
    let quiet_ink = style::c(olo_theme::readable(olo_theme::mix(p.panel_text, p.panel_background, 0.30), p.panel_background, 5.5));
    let cwd_full: SharedString = prompt.cwd.clone().into();
    let cwd_el = {
        let cwd = cwd_full.clone();
        let key = style::key(("run-cwd", &cwd));
        canvas(move |g, b| {
            let p = theme::palette();
            let font = style::mono_font(olo_kit::FontWeight::NORMAL);
            let font_sz = style::MONO_SIZE - 0.5;
            let shown = middle_elide_mono(g, &cwd, font_sz, &font, b.size.width);
            let baseline = style::baseline_at(g, b.center().y, style::PLAIN_SIZE);
            let r = style::label_on_baseline(g, b.left(), baseline, style::Align::Left, shown, font_sz, font, style::c(p.panel_text));
            g.agent(olo_kit::agent::Node::label(cwd.clone(), r));
        })
        .paint_key(key)
        .w_full()
        .min_w_0()
        .h(px(m::LABEL_ROW))
    };
    let folder_row = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(m::TIGHT))
        .child(div().flex_shrink_0().child(StringView::new("Folder:").color(quiet_ink).height(m::LABEL_ROW)))
        .child(div().flex_1().min_w_0().child(cwd_el));

    let on_choice = std::rc::Rc::new(on_choice);
    // Deny is the default button (see doc comment above — intentionally differs from olo-sudo).
    let deny = {
        let f = on_choice.clone();
        Button::new("Deny").default(true).on_click(move |_: &olo_kit::ClickEvent, cx| f(&false, cx))
    };
    let allow = Button::new("Allow").on_click(move |_: &olo_kit::ClickEvent, cx| on_choice(&true, cx));

    let ways_el = prompt.ways_note.map(|note| {
        let finger = prompt.ways.finger;
        let mark_ink = quiet_ink;
        let mark = canvas(move |g, b| {
            // Centre mark on the plain button label's capitals.
            let base = style::baseline_at(g, b.center().y, style::PLAIN_SIZE);
            let cap_mid = base - px(style::PLAIN_SIZE * style::CAP_HEIGHT / 2.0);
            let box_at = Bounds { origin: point(b.left(), cap_mid - px(6.0)), size: size(px(12.0), px(12.0)) };
            paint_biometric_mark(g, box_at, finger, mark_ink);
        })
        .paint_key(style::key(("run-bio-mark", finger, style::ink_key(Some(mark_ink)))))
        .w(px(12.0))
        .h(px(m::CONTROL_HEIGHT))
        .flex_shrink_0();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .min_w_0()
            .child(mark)
            .child(StringView::new(note).size(style::DETAIL_SIZE).beside(style::PLAIN_SIZE).color(quiet_ink).height(m::CONTROL_HEIGHT))
    });

    let buttons = div().flex().flex_row().items_center().gap(px(m::SPACING + 2.0)).flex_shrink_0().child(deny).child(allow);
    let decision_row = match ways_el {
        Some(ways) => div().w_full().flex().flex_row().items_center().justify_between().gap(px(m::SPACING)).child(ways).child(buttons),
        None => div().w_full().flex().flex_row().items_center().justify_end().child(buttons),
    };

    let mut frame = AlertFrame::new("authentication")
        .child(alert_title("Run Command on This Computer"))
        .child(div().h(px(m::TIGHT)))
        .child(render_host_line(&prompt.host, content_w))
        .child(div().h(px(m::TIGHT)))
        .child(well)
        .child(div().h(px(m::TIGHT)))
        .child(folder_row);

    if prompt.queued > 1 {
        let more = prompt.queued - 1;
        let msg = if more == 1 { "1 more command waiting.".to_owned() } else { format!("{more} more commands waiting.") };
        frame = frame.child(div().h(px(4.0))).child(StringView::new(msg).small(true).color(quiet_ink).height(m::LABEL_ROW));
    }
    // 18 pt above the decision row (~20 pt from Folder's baseline to the top of
    // Deny's default ring), plus 3 pt below so Deny's outer default ring balances
    // the top and right margins cleanly.
    frame.child(div().h(px(18.0))).child(decision_row).child(div().h(px(3.0))).into_element()
}

#[cfg(test)]
mod command_tests {
    use olo_rex_panels::parts::command_lines;

    use super::{WrappedLine, wrap_run_command};

    #[test]
    fn wrap_run_command_distinguishes_shell_breaks_from_mid_command_wraps() {
        // Break after `&&`: column 0, no `↩`, no indent.
        let cmd = "systemctl --user status pipewire && pactl list short sinks";
        let lines = wrap_run_command(cmd, 46);
        assert_eq!(
            lines,
            vec![
                WrappedLine { text: "systemctl --user status pipewire &&".to_owned(), mid_wrap: false, indented: false },
                WrappedLine { text: "pactl list short sinks".to_owned(), mid_wrap: false, indented: false },
            ]
        );
        // Mid-command wrap: carries `↩` and indents continuation in layout (no synthetic spaces).
        let wrapped = wrap_run_command("systemctl --user status pipewire pipewire-pulse wireplumber", 36);
        assert_eq!(wrapped.len(), 2);
        assert!(wrapped[0].mid_wrap && !wrapped[0].indented);
        assert!(!wrapped[1].mid_wrap && wrapped[1].indented);
        assert!(!wrapped[1].text.starts_with(' '));
        let joined: String = wrapped.into_iter().map(|l| l.text).collect();
        assert_eq!(joined, "systemctl --user status pipewire pipewire-pulse wireplumber");
        // Real newlines stay explicit at column 0 and preserve real indentation.
        let multi = wrap_run_command("echo first\n  echo indented", 46);
        assert_eq!(multi, vec![WrappedLine { text: "echo first".to_owned(), mid_wrap: false, indented: false }, WrappedLine { text: "  echo indented".to_owned(), mid_wrap: false, indented: false },]);
    }

    /// A command is set on lines as one is written out by hand: broken
    /// after a pipe or an `&&`, a long part at a space with a backslash,
    /// what follows the first line set in; a short one is left alone.
    #[test]
    fn a_command_is_broken_where_one_would_break_it() {
        assert_eq!(command_lines("rm -f /usr/local/bin/rex", 60), ["rm -f /usr/local/bin/rex"]);
        assert_eq!(
            command_lines("curl -fsSL https://pkgs.superlogical.com/rex/install.sh | sh -s -- --channel snapshot", 60),
            ["curl -fsSL https://pkgs.superlogical.com/rex/install.sh |", "  sh -s -- --channel snapshot"]
        );
        assert_eq!(
            command_lines("systemctl disable --now rex-login-server.socket rex-login-server.service && rm -rf /run/rex", 60),
            ["systemctl disable --now rex-login-server.socket \\", "  rex-login-server.service &&", "  rm -rf /run/rex"]
        );
        // No line is longer than the room, where there is a space to break at; put back together it is the command.
        for most in [30, 44, 60, 90] {
            for command in [
                "curl -fsSL https://pkgs.superlogical.com/rex/install.sh | sh -s -- --channel snapshot",
                "systemctl disable --now rex-login-server.socket rex-login-server.service && rm -rf /run/rex",
                "usermod --append --groups rex alice",
                "a | b && c | d",
            ] {
                let lines = command_lines(command, most);
                assert!(lines.iter().all(|l| l.chars().count() <= most || !l.trim().trim_end_matches(" \\").contains(' ')), "{most}: {lines:?}");
                let joined = lines.iter().map(|l| l.trim().trim_end_matches('\\').trim_end()).collect::<Vec<_>>().join(" ");
                assert_eq!(joined, command, "{most}");
                assert!(lines.iter().skip(1).all(|l| l.starts_with("  ")) && !lines[0].starts_with(' '));
            }
        }
    }
}
