//! The manage socket: what Olo Rex Client says of its hosts to another
//! program, and what that program asks of it (`olo-rex-manage` has the
//! words, and why: host management is in Preferences ▸ Olo Rex Client,
//! which is another program than the one that holds the connections).
//!
//! A client says which pages it shows; each is said at once as it
//! stands and again when it stands otherwise ([`changed`], called where
//! the app's own windows are told to draw again). A page nobody shows is
//! not worked out, and nothing is said while nothing changes: what was
//! last said to a connection is kept, and the same again is not sent.
//!
//! What is asked ([`olo_rex_manage::Do`]) is done on the app's own
//! thread, as a window's button does it ([`Asked`], through the kit's
//! proxy): it opens windows and reads what they read. How it went is
//! told to the connection that asked, by the id it gave: `done` once it
//! is taken up, and `failed` or `said` when the hub has more to say of
//! it (a [`Feedback`] of this connection's, as a window has its own).
//!
//! Only this account's programs are answered (`SO_PEERCRED`, and the
//! socket is the account's alone).

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    os::unix::fs::PermissionsExt as _,
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use olo_rex_manage::{Access, Ask, Diagnostics, Do, Hosts, Page, Ports, Step, Tell};
use olo_sync::Mutex;
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader},
    net::{UnixListener, UnixStream},
    sync::{Notify, mpsc},
};

use crate::{
    hub::{HostConnState, RexHub},
    panels,
    ui::Feedback,
};

/// The longest line a client may say (a `show` or a `do`: a few hundred
/// bytes at most).
const LONGEST_ASK: usize = 64 * 1024;
/// How many clients are answered at once: Preferences, and an agent or
/// two.
const MOST_CLIENTS: usize = 16;

struct Conn {
    shows: BTreeSet<Page>,
    /// What each page was last said as, to this connection.
    said: HashMap<Page, String>,
    tx: mpsc::UnboundedSender<String>,
}

#[derive(Default)]
struct Server {
    conns: Mutex<HashMap<u64, Conn>>,
    /// How many connections show a page: none, and a change is nobody's
    /// to hear of.
    showing: AtomicUsize,
    changed: Notify,
    /// Whose each feedback of an ask is: the connection and the ask's
    /// id, by the feedback's own number. The last few: a host's answer
    /// to something asked long ago is nobody's news.
    asks: Mutex<VecDeque<(u64, u64, u64)>>,
}

static SERVER: OnceLock<Arc<Server>> = OnceLock::new();

/// Something a page is drawn from may stand otherwise. Nothing where no
/// client shows a page.
pub fn changed() {
    if let Some(server) = SERVER.get()
        && server.showing.load(Ordering::Relaxed) > 0
    {
        server.changed.notify_one();
    }
}

/// One thing a client asked, on its way to the app's own thread.
pub struct Asked {
    conn: u64,
    id: u64,
    what: Do,
}

fn tell(conn: u64, what: &Tell) {
    let Some(server) = SERVER.get() else { return };
    let Ok(line) = serde_json::to_string(what) else { return };
    if let Some(c) = server.conns.lock().unwrap_or_else(|e| e.into_inner()).get(&conn) {
        let _ = c.tx.send(line);
    }
}

/// A feedback of the ask `id` of connection `conn`: what the hub says of
/// it goes to that connection ([`heard`]).
fn feedback(conn: u64, id: u64) -> Feedback {
    let fb = Feedback::for_manage();
    if let Some(server) = SERVER.get() {
        let mut asks = server.asks.lock().unwrap_or_else(|e| e.into_inner());
        if asks.len() >= 64 {
            asks.pop_front();
        }
        asks.push_back((fb.serial(), conn, id));
    }
    fb
}

/// What the hub said of an ask, by its feedback's number: a problem
/// (`title`, and `why` where there is more), or a word of how it went.
pub fn heard(serial: u64, said: Result<String, (String, Option<String>)>) {
    let Some(server) = SERVER.get() else { return };
    let whose = server.asks.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(s, ..)| *s == serial).map(|(_, conn, id)| (*conn, *id));
    let Some((conn, id)) = whose else { return };
    match said {
        Ok(text) => tell(conn, &Tell::Said { id, text }),
        Err((title, why)) => tell(conn, &Tell::Failed { id, title, why }),
    }
}

/// What was asked of a host's page isn't one of its words (an agent's,
/// written by hand; or a pane of another build than this app).
fn not_understood(why: &serde_json::Error) -> (String, Option<String>) {
    ("not understood".into(), Some(why.to_string()))
}

/// No far host of the hub's by that key (none given: said so too).
fn no_host_said(host: Option<&str>) -> (String, Option<String>) {
    (olo_kit::tr!("No host “{}”", host.unwrap_or_default()).to_string(), None)
}

impl Asked {
    /// Done, on the app's own thread.
    pub fn go(&self, hub: &Arc<RexHub>) {
        let (conn, id) = (self.conn, self.id);
        let known = |host: &str| hub.state.lock().unwrap_or_else(|e| e.into_inner()).hosts.contains_key(host);
        let no_host = |host: &str| Err((olo_kit::tr!("No host “{}”", host).to_string(), None));
        let went: Result<(), (String, Option<String>)> = match &self.what {
            Do::Connect { host } if known(host) => {
                hub.connect_host(host);
                Ok(())
            }
            Do::Disconnect { host } if known(host) => {
                hub.disconnect_host(host);
                Ok(())
            }
            Do::Connect { host } | Do::Disconnect { host } => no_host(host),
            Do::Forward { host, port, keep } => {
                let session = hub.state.lock().unwrap_or_else(|e| e.into_inner()).hosts.get(host).filter(|h| !h.is_local).and_then(|h| h.session_summaries.first().map(|s| s.session_id.clone()));
                match session {
                    Some(session) if *port > 0 => {
                        hub.add_local_forward(host, &session, "127.0.0.1".to_owned(), *port, 0, false, *keep, feedback(conn, id));
                        Ok(())
                    }
                    Some(_) => Err((olo_kit::words::tr("Couldn’t forward the port").into(), Some(olo_kit::words::tr("A port is a number from 1 to 65535.").into()))),
                    None => Err((
                        olo_kit::words::tr("Couldn’t forward the port").into(),
                        Some(olo_kit::words::tr("That host has no session to forward through. Connect to it and open a session first.").into()),
                    )),
                }
            }
            Do::KeepForward { id: forward, keep } => {
                hub.set_forward_kept(forward, *keep);
                Ok(())
            }
            Do::StopForward { id: forward } => {
                hub.remove_forward(forward);
                Ok(())
            }
            Do::OpenPort(kind) => {
                match kind {
                    olo_rex_manage::PortKind::Listening { port, here: true, .. } => hub.open_local_port(*port, feedback(conn, id)),
                    olo_rex_manage::PortKind::Listening { host_key, session_id, port, here: false } => {
                        hub.add_local_forward(host_key, session_id, "127.0.0.1".to_owned(), *port, 0, true, false, feedback(conn, id))
                    }
                    olo_rex_manage::PortKind::Forwarded { local_port, .. } => hub.open_local_port(*local_port, feedback(conn, id)),
                }
                Ok(())
            }
            Do::Tailscale(action) => {
                use crate::tailscale::Action;
                use olo_rex_manage::Tailscale;
                let action = match action {
                    Tailscale::Enable => Action::Enable,
                    Tailscale::Disable => Action::Disable,
                    Tailscale::Login => Action::Login,
                    Tailscale::OpenLink(page) => Action::OpenLink(page.clone()),
                };
                hub.change_tailscale("local", action, feedback(conn, id));
                Ok(())
            }
            Do::Open { window, host } => {
                if crate::ui::open_for_manage(hub, *window, host.as_deref()) {
                    Ok(())
                } else {
                    Err((olo_kit::words::tr("Couldn’t open that").into(), Some(olo_kit::words::tr("Olo Rex Client has no such window for this host.").into())))
                }
            }
            Do::ReloadServer { host } if known(host) => {
                hub.reload_server_config(host, feedback(conn, id));
                Ok(())
            }
            Do::ReloadServer { host } => no_host(host),
            Do::ShowHost { host, tab } => {
                if crate::ui::show_host(hub, host.as_deref(), tab.as_deref()) {
                    Ok(())
                } else {
                    no_host(host.as_deref().unwrap_or_default())
                }
            }
            Do::Host(what) => match serde_json::from_value::<olo_rex_panels::host_panel::HostDo>(what.clone()) {
                Ok(what) => {
                    crate::ui::host_do(hub, what);
                    Ok(())
                }
                Err(e) => Err(not_understood(&e)),
            },
            Do::ShowServer { host, update } => {
                if crate::ui::show_server(hub, host.as_deref(), *update) {
                    Ok(())
                } else {
                    Err((
                        olo_kit::words::tr("Couldn’t open that").into(),
                        Some(olo_kit::words::tr("That host’s Rex server can’t be looked after from here: it isn’t reached over SSH as an account.").into()),
                    ))
                }
            }
            Do::Server(what) => match serde_json::from_value::<olo_rex_panels::server_panel::ServerAsk>(what.clone()) {
                Ok(what) => {
                    crate::ui::server_ask(hub, what);
                    Ok(())
                }
                Err(e) => Err(not_understood(&e)),
            },
            // The app's other windows of a host, which are Preferences'
            // now (`asks`).
            Do::ShowAccount { host } => crate::asks::show_account(hub, host.as_deref()).then_some(()).ok_or_else(|| no_host_said(host.as_deref())),
            Do::Account(what) => match serde_json::from_value(what.clone()) {
                Ok(what) => {
                    crate::asks::account_do(hub, what);
                    Ok(())
                }
                Err(e) => Err(not_understood(&e)),
            },
            Do::ShowCarry { host } => crate::asks::show_carry(hub, host.as_deref()).then_some(()).ok_or_else(|| no_host_said(host.as_deref())),
            Do::Carry(what) => match serde_json::from_value(what.clone()) {
                Ok(what) => {
                    crate::asks::carry_ask(hub, what);
                    Ok(())
                }
                Err(e) => Err(not_understood(&e)),
            },
            Do::Repos(what) => match serde_json::from_value(what.clone()) {
                Ok(what) => crate::asks::repos_ask(hub, what),
                Err(e) => Err(not_understood(&e)),
            },
            Do::Setup(what) => match serde_json::from_value(what.clone()) {
                Ok(what) => crate::asks::setup_ask(hub, what),
                Err(e) => Err(not_understood(&e)),
            },
            Do::ShowMove { host } => {
                if crate::asks::show_move(hub, host.as_deref()) {
                    Ok(())
                } else {
                    Err((
                        olo_kit::words::tr("Couldn’t move that account").into(),
                        Some(olo_kit::words::tr("An account is moved from a host reached over SSH, with another such host connected to move it to.").into()),
                    ))
                }
            }
            Do::Move(what) => match serde_json::from_value(what.clone()) {
                Ok(what) => {
                    crate::asks::move_do(hub, what);
                    Ok(())
                }
                Err(e) => Err(not_understood(&e)),
            },
            Do::ShowBackupRestore { host } => crate::backup::show_restore(hub, host.as_deref()).then_some(()).ok_or_else(|| no_host_said(host.as_deref())),
            Do::BackupRestore(what) => match serde_json::from_value::<olo_rex_panels::records::BackupRestoreDo>(what.clone()) {
                Ok(what) => {
                    crate::backup::restore_do(hub, what);
                    Ok(())
                }
                Err(e) => Err(not_understood(&e)),
            },
        };
        match went {
            Ok(()) => tell(conn, &Tell::Done { id }),
            Err((title, why)) => tell(conn, &Tell::Failed { id, title, why }),
        }
        // (What it did shows on the pages: said now, not at the hub's
        // next word of something else.)
        changed();
    }
}

fn wire_light(light: panels::Light) -> olo_rex_manage::Light {
    match light {
        panels::Light::On => olo_rex_manage::Light::On,
        panels::Light::Waiting => olo_rex_manage::Light::Waiting,
        panels::Light::Down => olo_rex_manage::Light::Down,
        panels::Light::Off => olo_rex_manage::Light::Off,
    }
}

fn wire_kind(kind: &panels::PortKind) -> olo_rex_manage::PortKind {
    match kind.clone() {
        panels::PortKind::Listening { host_key, session_id, port, here } => olo_rex_manage::PortKind::Listening { host_key, session_id, port, here },
        panels::PortKind::Forwarded { id, local_port, failed } => olo_rex_manage::PortKind::Forwarded { id, local_port, failed },
    }
}

/// The hosts as they stand.
pub fn hosts(hub: &RexHub, waits_for_agent: &dyn Fn(&str) -> bool) -> Hosts {
    Hosts {
        rows: panels::host_rows(hub, waits_for_agent)
            .into_iter()
            .map(|h| olo_rex_manage::HostRow {
                far: !h.local,
                sessions: h.sessions,
                forwards: Some(h.forwards),
                key: h.key,
                name: h.name,
                address: h.address,
                light: wire_light(h.light),
                state: h.state,
                trouble: h.trouble,
                local: h.local,
                connects: h.connects,
                disconnects: h.disconnects,
                managed: h.managed,
                line: h.line,
            })
            .collect(),
    }
}

/// The ports as they stand, and the hosts one can be forwarded from.
pub fn ports(hub: &RexHub) -> Ports {
    let rows = panels::port_rows(hub)
        .into_iter()
        .map(|p| olo_rex_manage::PortRow {
            kind: wire_kind(&p.kind),
            port: p.port,
            here: p.here,
            program: p.program,
            host: p.host,
            made: p.made,
            kept: p.kept,
            light: wire_light(p.light),
            state: p.state,
            line: p.line,
            trouble: p.trouble,
        })
        .collect();
    let st = hub.state.lock().unwrap_or_else(|e| e.into_inner());
    let from = st
        .host_order
        .iter()
        .filter_map(|k| st.hosts.get(k))
        .filter(|h| !h.is_local && !h.session_summaries.is_empty())
        .map(|h| (h.key.clone(), if h.label.is_empty() { h.endpoint_raw.clone() } else { h.label.clone() }))
        .collect();
    Ports { rows, from }
}

/// Remote access to this computer's own server, as it stands.
pub fn access(hub: &RexHub) -> Access {
    use olo_rex_manage::Light;
    let (status, connected) = {
        let st = hub.state.lock().unwrap_or_else(|e| e.into_inner());
        let h = st.hosts.get("local");
        (h.and_then(|x| x.tailscale.clone()), h.is_some_and(|x| x.conn_state == HostConnState::Connected))
    };
    let status = status.as_ref().filter(|_| connected);
    let step = panels::step_of(status);
    let on = status.is_some_and(|s| matches!(s.state.as_str(), "starting" | "needs_login" | "running" | "connected" | "needs_machine_auth" | "stopping"));
    let (light, stands): (Light, String) = match &step {
        // (The address is in the group below: not said twice.)
        Step::Pair(_) => (Light::On, olo_kit::words::tr("Your other devices on Tailscale can reach these sessions.").into()),
        Step::SignIn(_) => (Light::Waiting, olo_kit::words::tr("Waiting for you to sign in…").into()),
        Step::Off if !connected => (Light::Down, crate::tailscale::state_line(status, connected)),
        Step::Off if status.is_some_and(|s| matches!(s.state.as_str(), "starting" | "running" | "connected" | "stopping")) => (Light::Waiting, crate::tailscale::state_line(status, connected)),
        Step::Off => (Light::Off, crate::tailscale::state_line(status, connected)),
    };
    Access { known: status.is_some(), on, light, stands, step }
}

/// What the app and this computer's own server are.
pub fn diagnostics(hub: &RexHub, agent: &olo_rex_client::AgentStatus) -> Diagnostics {
    let (rows, version_info, debug_info) = panels::diagnostics_rows(hub, agent);
    Diagnostics { rows: rows.into_iter().map(|(label, value)| (olo_kit::words::tr(label).to_owned(), value)).collect(), version_info, debug_info }
}

fn page_now(hub: &Arc<RexHub>, page: Page) -> Tell {
    match page {
        Page::Hosts => Tell::Hosts(hosts(hub, &|endpoint| crate::ui::waits_for_agent(endpoint))),
        Page::Ports => Tell::Ports(ports(hub)),
        Page::Access => Tell::Access(access(hub)),
        Page::Diagnostics => Tell::Diagnostics(diagnostics(hub, &crate::ui::ssh_agent())),
        // (The app's own records, as they are: `olo-rex-panels` draws them.)
        Page::Host => Tell::Host(crate::ui::host_page(hub).and_then(|page| serde_json::to_value(page).ok()).unwrap_or_default()),
        Page::Server => Tell::Server(crate::server::current().and_then(|managed| serde_json::to_value(managed).ok()).unwrap_or_default()),
        Page::Account => Tell::Account(crate::asks::account_page(hub)),
        Page::Carry => Tell::Carry(crate::asks::carry_page()),
        Page::Repos => Tell::Repos(crate::asks::repos_page(hub)),
        Page::Setup => Tell::Setup(crate::asks::setup_page()),
        Page::Move => Tell::Move(crate::asks::move_page()),
        Page::BackupRestore => Tell::BackupRestore(crate::backup::restore_page().and_then(|p| serde_json::to_value(p).ok()).unwrap_or_default()),
    }
}

/// Each page some connection shows, worked out once, and said to each
/// connection that shows it and was last told otherwise.
fn say_pages(server: &Server, hub: &Arc<RexHub>) {
    let wanted: BTreeSet<Page> = server.conns.lock().unwrap_or_else(|e| e.into_inner()).values().flat_map(|c| c.shows.iter().copied()).collect();
    // (Worked out with no lock of this module's held: the hub's own are
    // taken there.)
    let now: Vec<(Page, String)> = wanted.into_iter().filter_map(|page| serde_json::to_string(&page_now(hub, page)).ok().map(|line| (page, line))).collect();
    let mut conns = server.conns.lock().unwrap_or_else(|e| e.into_inner());
    for conn in conns.values_mut() {
        for (page, line) in &now {
            if conn.shows.contains(page) && conn.said.get(page) != Some(line) {
                conn.said.insert(*page, line.clone());
                let _ = conn.tx.send(line.clone());
            }
        }
    }
}

/// The pages that are of one thing the app holds while they are shown
/// (a host, its server as root, its account, its agent settings, a host
/// being set up, a move), and what lets go of each.
fn held(page: Page) -> Option<Do> {
    Some(match page {
        Page::Host => Do::ShowHost { host: None, tab: None },
        Page::Server => Do::ShowServer { host: None, update: false },
        Page::Account => Do::ShowAccount { host: None },
        Page::Carry => Do::ShowCarry { host: None },
        // (Back to the form: work that changes nothing on the host is
        // ended; a step being carried out is let finish.)
        Page::Setup => Do::Setup(serde_json::json!({"do": "back"})),
        Page::Move => Do::ShowMove { host: None },
        Page::BackupRestore => Do::ShowBackupRestore { host: None },
        Page::Hosts | Page::Ports | Page::Access | Page::Diagnostics | Page::Repos => return None,
    })
}

/// Which of the held pages some connection shows.
fn of_a_host(server: &Server) -> BTreeSet<Page> {
    let conns = server.conns.lock().unwrap_or_else(|e| e.into_inner());
    conns.values().flat_map(|c| c.shows.iter().copied()).filter(|page| held(*page).is_some()).collect()
}

/// The held pages that were shown (`before`) and no longer are by any
/// connection: the app lets go of what each was of, as it did when its
/// own window of it closed (a host, and root's connection to it; a move
/// not yet agreed to). (Nobody's ask: it is answered to no connection.)
fn let_go(server: &Server, before: BTreeSet<Page>, carry: &Arc<dyn Fn(Asked) + Send + Sync>) {
    let now = of_a_host(server);
    for what in before.difference(&now).filter_map(|page| held(*page)) {
        carry(Asked { conn: 0, id: 0, what });
    }
}

/// Whether some connection shows `page`: a pane of Preferences has its
/// window open, or an agent follows it.
pub fn shown(page: Page) -> bool {
    SERVER.get().is_some_and(|server| server.conns.lock().unwrap_or_else(|e| e.into_inner()).values().any(|c| c.shows.contains(&page)))
}

/// Listens on the manage socket, for as long as the app runs.
pub fn spawn(hub: &Arc<RexHub>) {
    // (What is asked goes to the app's own thread, where its windows are.)
    hub.rt.spawn(listen(hub.clone(), olo_rex_manage::socket_path(), Arc::new(|asked| olo_kit::proxy().send(asked))));
}

/// The socket at `sock`, served: what a client asks done is given to
/// `carry`, which has it done ([`Asked::go`]) on the app's own thread.
async fn listen(hub: Arc<RexHub>, sock: PathBuf, carry: Arc<dyn Fn(Asked) + Send + Sync>) {
    let server = SERVER.get_or_init(Default::default).clone();
    // (Another Olo Rex Client of this account answers there already:
    // it stays that one's. A second, started beside it, serves no
    // pane; one in a test desktop has a socket of its own,
    // `OLO_REX_MANAGE_SOCK`.)
    if UnixStream::connect(&sock).await.is_ok() {
        tracing::warn!("manage socket {}: another Olo Rex Client answers there; not served by this one", sock.display());
        return;
    }
    // Made beside its place and put there by a rename, the account's
    // alone and listening from the moment it has its name: a pane
    // that waits for the name (it watches the folder) is never
    // refused by a socket not yet listened on.
    let making = sock.with_extension(format!("sock.{}", std::process::id()));
    let _ = std::fs::remove_file(&making);
    let listener = match UnixListener::bind(&making) {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("manage socket {}: {e}", making.display());
            return;
        }
    };
    let placed = std::fs::set_permissions(&making, std::fs::Permissions::from_mode(0o600)).and_then(|()| std::fs::rename(&making, &sock));
    if let Err(e) = placed {
        tracing::error!("manage socket {}: {e}; not served", sock.display());
        let _ = std::fs::remove_file(&making);
        return;
    }
    // What changed is said by one task, however many said so meanwhile.
    let (s, h) = (server.clone(), hub.clone());
    tokio::spawn(async move {
        loop {
            s.changed.notified().await;
            say_pages(&s, &h);
        }
    });
    static NEXT: AtomicU64 = AtomicU64::new(1);
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                if server.conns.lock().unwrap_or_else(|e| e.into_inner()).len() >= MOST_CLIENTS {
                    continue;
                }
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                tokio::spawn(serve(server.clone(), hub.clone(), id, stream, carry.clone()));
            }
            Err(e) => {
                tracing::warn!("manage socket: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
    }
}

async fn serve(server: Arc<Server>, hub: Arc<RexHub>, id: u64, stream: UnixStream, carry: Arc<dyn Fn(Asked) + Send + Sync>) {
    // Only this account's own programs.
    let Ok(cred) = stream.peer_cred() else { return };
    // SAFETY: geteuid only reads this process's effective user.
    if cred.uid() != unsafe { libc::geteuid() } {
        return;
    }
    let (reading, mut writing) = stream.into_split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    server.conns.lock().unwrap_or_else(|e| e.into_inner()).insert(id, Conn { shows: BTreeSet::new(), said: HashMap::new(), tx });
    tell(id, &Tell::Hello { protocol: olo_rex_manage::PROTOCOL, version: env!("CARGO_PKG_VERSION").to_owned() });
    let writer = tokio::spawn(async move {
        while let Some(mut line) = rx.recv().await {
            line.push('\n');
            if writing.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    let mut reader = BufReader::new(reading);
    let mut line = Vec::new();
    loop {
        // (A line at a time, and none longer than an ask is: one that
        // doesn't end within that is no client of this socket's.)
        line.clear();
        match (&mut reader).take(LONGEST_ASK as u64 + 1).read_until(b'\n', &mut line).await {
            Ok(n) if n > 0 && line.ends_with(b"\n") => {}
            _ => break,
        }
        match serde_json::from_slice::<Ask>(&line) {
            Ok(Ask::Show(pages)) => {
                let before = of_a_host(&server);
                {
                    let mut conns = server.conns.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(conn) = conns.get_mut(&id) else { break };
                    let was = !conn.shows.is_empty();
                    conn.shows = pages.into_iter().collect();
                    // (A page shown again is said again, as it stands.)
                    let shows = conn.shows.clone();
                    conn.said.retain(|page, _| shows.contains(page));
                    match (was, conn.shows.is_empty()) {
                        (false, false) => {
                            server.showing.fetch_add(1, Ordering::Relaxed);
                        }
                        (true, true) => {
                            server.showing.fetch_sub(1, Ordering::Relaxed);
                        }
                        _ => {}
                    }
                }
                let_go(&server, before, &carry);
                say_pages(&server, &hub);
            }
            Ok(Ask::Do { id: ask, what }) => carry(Asked { conn: id, id: ask, what }),
            // (Not words of this protocol's: said so, by no id.)
            Err(e) => tell(id, &Tell::Failed { id: 0, title: "not understood".into(), why: Some(e.to_string()) }),
        }
    }
    let before = of_a_host(&server);
    if let Some(conn) = server.conns.lock().unwrap_or_else(|e| e.into_inner()).remove(&id)
        && !conn.shows.is_empty()
    {
        server.showing.fetch_sub(1, Ordering::Relaxed);
    }
    let_go(&server, before, &carry);
    writer.abort();
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use olo_rex_manage::{Client, Light};

    use super::*;
    use crate::hub::HostRuntime;

    /// A pane's whole talk with the app, over a socket of the test's own
    /// and a hub with one far host: the page it shows is said as it
    /// stands; what it asks of no host is refused, by the ask's id, and
    /// nothing is said again of a page that stands as it did; what it
    /// asks of the host is done there, answered, and the page said again
    /// as it then stands. (Preferences draws from exactly these words:
    /// a page not pushed is a Connect button that seems to do nothing; a
    /// page said again at every nudge is work at rest.)
    ///
    /// And a host's own page (protocol 2), which Preferences draws beside
    /// its list: asked for by the host's key, it is said whole, in the
    /// records the page is drawn from; a button's own word is done here
    /// and the page said again as it then reads (else a tab clicked in
    /// the pane never changes); and when the pane shows it no more the
    /// app lets go of the host (else root's connection to it is kept for
    /// a page nobody looks at).
    #[test]
    fn a_pane_is_told_how_the_hosts_stand_and_what_it_asks_is_done() {
        let _account = crate::account::tests::turn();
        let scratch = crate::test_dir::with_limit("rx-", 107 - "/manage.sock.4294967295".len());
        let dir = scratch.path().to_owned();
        let sock = dir.join("manage.sock");
        let hub = RexHub::test_offline(|_| {});
        {
            let mut st = hub.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut host = HostRuntime::test_connected("far", HashMap::new());
            (host.label, host.is_local, host.endpoint_raw) = ("Build".into(), false, "ssh://you@127.0.0.1:1".into());
            st.hosts.insert("far".into(), host);
            st.host_order.push("far".into());
        }
        let doer = hub.clone();
        hub.rt.spawn(listen(hub.clone(), sock.clone(), Arc::new(move |asked: Asked| asked.go(&doer))));
        // (The hub's runtime is the test's own thread: it runs while the
        // test waits.)
        let wait = |what: &str, ready: &mut dyn FnMut() -> bool| {
            hub.rt.block_on(async {
                let waited = tokio::time::timeout(Duration::from_secs(10), async {
                    while !ready() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                });
                waited.await.unwrap_or_else(|_| panic!("timed out waiting for {what}"));
            });
        };
        wait("the socket", &mut || sock.exists());
        assert_eq!(std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777, 0o600, "the account's alone");

        let (tx, rx) = std::sync::mpsc::channel::<Tell>();
        let client = Client::connect_at(&sock, move |tell| drop(tx.send(tell)), || {}).expect("the socket answers");
        let next = |what: &str| -> Tell {
            let mut word = None;
            wait(what, &mut || {
                word = rx.try_recv().ok();
                word.is_some()
            });
            word.expect("a word")
        };
        assert!(matches!(next("hello"), Tell::Hello { protocol: olo_rex_manage::PROTOCOL, .. }));

        assert!(client.say(&Ask::Show(vec![Page::Hosts])));
        let Tell::Hosts(hosts) = next("the hosts, as they stand") else { panic!("not the hosts") };
        let far = hosts.rows.iter().find(|h| h.key == "far").expect("the far host has a row");
        assert_eq!((far.name.as_str(), far.light, far.state.as_str(), far.connects, far.disconnects, far.far), ("Build", Light::On, "Connected", false, true, true), "{far:?}");

        // Asked of a host that isn't one: refused by the ask's id. (The
        // page stands as it did, and is not said again: the next word is
        // the next ask's answer.)
        assert!(client.say(&Ask::Do { id: 1, what: Do::Disconnect { host: "nobody".into() } }));
        let refused = next("the refusal");
        assert!(matches!(&refused, Tell::Failed { id: 1, title, .. } if title.contains("nobody")), "{refused:?}");

        // The host's own page. (The app keeps one host's at a time, as
        // its window was of one: the other tests that set it wait.)
        {
            use olo_rex_panels::{host_panel::HostDo, records::HostPage};
            let _one_host = crate::host::TEST_LIVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            crate::host::close();
            assert!(client.say(&Ask::Show(vec![Page::Hosts, Page::Host])));
            assert_eq!(next("the page of no host"), Tell::Host(serde_json::Value::Null));
            // (Its answer and the page come in either order: the page is
            // what is waited for.)
            let page = |what: &str| -> HostPage {
                loop {
                    match next(what) {
                        Tell::Host(said) if !said.is_null() => break serde_json::from_value(said).expect("the page reads as the records Preferences draws from"),
                        Tell::Done { .. } => {}
                        other => panic!("{what}: {other:?}"),
                    }
                }
            };
            assert!(client.say(&Ask::Do { id: 3, what: Do::ShowHost { host: Some("far".into()), tab: Some("files".into()) } }));
            let said = page("the far host's page");
            assert_eq!((said.shown.key.as_str(), said.shown.tab, said.stands.name.as_str(), said.stands.conn.clone()), ("far", 2, "Build", HostConnState::Connected), "{said:?}");
            assert!(client.say(&Ask::Do { id: 4, what: Do::Host(serde_json::to_value(HostDo::Tab(1)).unwrap()) }));
            // (A page said for another reason before the ask was taken up
            // still has the tab before: the one waited for is the page at
            // the tab asked for, which `next` gives ten seconds to come.)
            while page("the page, at the tab its button chose").shown.tab != 1 {}
            // (A host that isn't one: refused, and the page stays the far
            // host's.)
            assert!(client.say(&Ask::Do { id: 5, what: Do::ShowHost { host: Some("nobody".into()), tab: None } }));
            // (The far host's page may be said again meanwhile, whenever
            // it reads otherwise: what the host answers of its pool comes
            // when it comes, here a port that refuses. On a busy
            // computer it came here, and before the answer below, and the
            // test read it as the answer: 2026-12-02, a release's suite.)
            let refused = loop {
                match next("the refusal of a page of no host") {
                    Tell::Done { .. } | Tell::Host(_) => {}
                    other => break other,
                }
            };
            assert!(matches!(&refused, Tell::Failed { id: 5, .. }), "{refused:?}");
            assert_eq!(crate::host::current().map(|shown| shown.key), Some("far".to_owned()));
            // The pane shows another section: the host is let go of.
            assert!(client.say(&Ask::Show(vec![Page::Hosts])));
            wait("the host let go of", &mut || crate::host::current().is_none());
        }

        // The five windows of a host moved to Preferences (protocol 3):
        // account, agent settings, repositories, add host / setup, and
        // move. Each is said as the records `olo-rex-panels` draws from,
        // refuses invalid asks by id, applies its actions, and lets go
        // of what it held when no connection shows its page any longer.
        {
            use olo_rex_client::{ServerMode, repos::Repo};
            use olo_rex_panels::{
                account, carry,
                carry::CarryAsk,
                moving,
                repos_panel::{self, ReposAsk},
                setup,
                setup_panel::SetupAsk,
            };

            // Repositories: invalid entry rejected whole; valid list kept and pushed.
            assert!(client.say(&Ask::Show(vec![Page::Hosts, Page::Repos])));
            let repos_page = |what: &str| -> repos_panel::Page {
                loop {
                    match next(what) {
                        Tell::Repos(said) if !said.is_null() => break serde_json::from_value(said).expect("repos page reads as records"),
                        Tell::Done { .. } | Tell::Host(_) => {}
                        other => panic!("{what}: {other:?}"),
                    }
                }
            };
            assert!(repos_page("initial empty repos").repos.is_empty());
            assert!(client.say(&Ask::Do { id: 10, what: Do::Repos(serde_json::to_value(ReposAsk::Set(vec![Repo { url: String::new(), folder: String::new(), setup: String::new() }])).unwrap()) }));
            let refused = loop {
                match next("refusal of empty repo url") {
                    Tell::Done { .. } | Tell::Host(_) | Tell::Repos(_) => {}
                    other => break other,
                }
            };
            assert!(matches!(&refused, Tell::Failed { id: 10, title, .. } if title.contains("repositories")), "{refused:?}");
            let repo = Repo { url: "git@github.com:example/olo.git".into(), folder: "~/src/olo".into(), setup: String::new() };
            assert!(client.say(&Ask::Do { id: 11, what: Do::Repos(serde_json::to_value(ReposAsk::Set(vec![repo.clone()])).unwrap()) }));
            assert_eq!(repos_page("kept repository pushed").repos, vec![repo]);

            // Account: null until shown for a far host; unknown host refused; let go when unshown.
            crate::account::close();
            assert!(client.say(&Ask::Show(vec![Page::Hosts, Page::Account])));
            let wait_account_null = loop {
                match next("account null") {
                    Tell::Account(v) if v.is_null() => break true,
                    Tell::Done { .. } | Tell::Host(_) | Tell::Repos(_) => {}
                    other => panic!("account null: {other:?}"),
                }
            };
            assert!(wait_account_null);
            assert!(client.say(&Ask::Do { id: 12, what: Do::ShowAccount { host: Some("nobody".into()) } }));
            let refused = loop {
                match next("refusal of unknown account host") {
                    Tell::Done { .. } | Tell::Host(_) | Tell::Repos(_) | Tell::Account(_) => {}
                    other => break other,
                }
            };
            assert!(matches!(&refused, Tell::Failed { id: 12, .. }), "{refused:?}");
            assert!(client.say(&Ask::Do { id: 13, what: Do::ShowAccount { host: Some("far".into()) } }));
            let acct: account::Page = loop {
                match next("far host account page") {
                    Tell::Account(v) if !v.is_null() => break serde_json::from_value(v).expect("account page reads as records"),
                    Tell::Done { .. } | Tell::Host(_) | Tell::Repos(_) => {}
                    other => panic!("account page: {other:?}"),
                }
            };
            assert_eq!((acct.shown.key.as_str(), acct.stands.name.as_str()), ("far", "Build"));
            assert!(client.say(&Ask::Show(vec![Page::Hosts])));
            wait("account let go of", &mut || crate::account::current().is_none());

            // Agent Settings (carry): opened, tab switched over the socket, let go when unshown.
            crate::carry::close();
            assert!(client.say(&Ask::Show(vec![Page::Hosts, Page::Carry])));
            loop {
                match next("carry null") {
                    Tell::Carry(v) if v.is_null() => break,
                    Tell::Done { .. } | Tell::Host(_) | Tell::Account(_) => {}
                    other => panic!("carry null: {other:?}"),
                }
            }
            assert!(client.say(&Ask::Do { id: 14, what: Do::ShowCarry { host: Some("far".into()) } }));
            let shown: carry::Shown = loop {
                match next("far host carry page") {
                    Tell::Carry(v) if !v.is_null() => break serde_json::from_value(v).expect("carry page reads as records"),
                    Tell::Done { .. } | Tell::Account(_) => {}
                    other => panic!("carry page: {other:?}"),
                }
            };
            assert_eq!((shown.key.as_str(), shown.tab), ("far", 0));
            assert!(client.say(&Ask::Do { id: 15, what: Do::Carry(serde_json::to_value(CarryAsk::Tab(1)).unwrap()) }));
            loop {
                match next("carry page at tab 1") {
                    Tell::Carry(v) if !v.is_null() => {
                        let c: carry::Shown = serde_json::from_value(v).expect("carry page");
                        if c.tab == 1 {
                            break;
                        }
                    }
                    Tell::Done { .. } | Tell::Account(_) => {}
                    other => panic!("carry tab 1: {other:?}"),
                }
            }
            assert!(client.say(&Ask::Show(vec![Page::Hosts])));
            wait("carry let go of", &mut || crate::carry::current().is_none());

            // Setup (Add Host): empty address refused; valid SSH host starts Looking; let go cancels it.
            crate::setup::back();
            assert!(client.say(&Ask::Show(vec![Page::Hosts, Page::Setup])));
            loop {
                match next("setup null") {
                    Tell::Setup(v) if v.is_null() => break,
                    Tell::Done { .. } | Tell::Account(_) | Tell::Carry(_) => {}
                    other => panic!("setup null: {other:?}"),
                }
            }
            assert!(
                client.say(&Ask::Do {
                    id: 16,
                    what: Do::Setup(serde_json::to_value(SetupAsk::Begin { name: String::new(), address: String::new(), mode: ServerMode::default(), set_up: true }).unwrap()),
                })
            );
            let refused = loop {
                match next("refusal of empty host address") {
                    Tell::Done { .. } | Tell::Account(_) | Tell::Carry(_) | Tell::Setup(_) => {}
                    other => break other,
                }
            };
            assert!(matches!(&refused, Tell::Failed { id: 16, title, .. } if title.contains("add the host")), "{refused:?}");
            assert!(client.say(&Ask::Do {
                id: 17,
                what: Do::Setup(serde_json::to_value(SetupAsk::Begin { name: "lab".into(), address: "ssh://you@127.0.0.2:1".into(), mode: ServerMode::default(), set_up: true }).unwrap()),
            }));
            let st: setup::Setup = loop {
                match next("setup looking page") {
                    Tell::Setup(v) if !v.is_null() => break serde_json::from_value(v).expect("setup page reads as records"),
                    Tell::Done { .. } | Tell::Account(_) | Tell::Carry(_) => {}
                    other => panic!("setup page: {other:?}"),
                }
            };
            assert_eq!(st.name, "lab");
            assert!(client.say(&Ask::Show(vec![Page::Hosts])));
            wait("setup let go of", &mut || crate::setup::current().is_none());

            // Move Account: unknown host refused; far SSH host opens Choosing; let go cancels it.
            crate::moving::cancel(&hub);
            assert!(client.say(&Ask::Show(vec![Page::Hosts, Page::Move])));
            loop {
                match next("move null") {
                    Tell::Move(v) if v.is_null() => break,
                    Tell::Done { .. } | Tell::Account(_) | Tell::Carry(_) | Tell::Setup(_) => {}
                    other => panic!("move null: {other:?}"),
                }
            }
            assert!(client.say(&Ask::Do { id: 18, what: Do::ShowMove { host: Some("nobody".into()) } }));
            let refused = loop {
                match next("refusal of unknown move host") {
                    Tell::Done { .. } | Tell::Account(_) | Tell::Carry(_) | Tell::Setup(_) | Tell::Move(_) => {}
                    other => break other,
                }
            };
            assert!(matches!(&refused, Tell::Failed { id: 18, title, .. } if title.contains("move")), "{refused:?}");
            assert!(client.say(&Ask::Do { id: 19, what: Do::ShowMove { host: Some("far".into()) } }));
            let mv: moving::Move = loop {
                match next("move choosing page") {
                    Tell::Move(v) if !v.is_null() => break serde_json::from_value(v).expect("move page reads as records"),
                    Tell::Done { .. } | Tell::Account(_) | Tell::Carry(_) | Tell::Setup(_) => {}
                    other => panic!("move page: {other:?}"),
                }
            };
            assert_eq!(mv.source, "far");
            assert!(client.say(&Ask::Show(vec![Page::Hosts])));
            wait("move let go of", &mut || crate::moving::current().is_none());

            // Backup Restore (protocol 4): null until opened, unknown host refused, opens for far host, lets go when unshown.
            crate::backup::show_restore(&hub, None);
            assert!(client.say(&Ask::Show(vec![Page::Hosts, Page::BackupRestore])));
            loop {
                match next("backup restore null") {
                    Tell::BackupRestore(v) if v.is_null() => break,
                    Tell::Done { .. } | Tell::Account(_) | Tell::Carry(_) | Tell::Setup(_) | Tell::Move(_) => {}
                    other => panic!("backup restore null: {other:?}"),
                }
            }
            assert!(client.say(&Ask::Do { id: 20, what: Do::ShowBackupRestore { host: Some("nobody".into()) } }));
            let refused = loop {
                match next("refusal of unknown backup restore host") {
                    Tell::Done { .. } | Tell::Account(_) | Tell::Carry(_) | Tell::Setup(_) | Tell::Move(_) | Tell::BackupRestore(_) => {}
                    other => break other,
                }
            };
            assert!(matches!(&refused, Tell::Failed { id: 20, .. }), "{refused:?}");
            assert!(client.say(&Ask::Do { id: 21, what: Do::ShowBackupRestore { host: Some("far".into()) } }));
            let br: olo_rex_panels::records::HostBackupRestorePage = loop {
                match next("backup restore page") {
                    Tell::BackupRestore(v) if !v.is_null() => break serde_json::from_value(v).expect("backup restore page reads as records"),
                    Tell::Done { .. } | Tell::Account(_) | Tell::Carry(_) | Tell::Setup(_) | Tell::Move(_) => {}
                    other => panic!("backup restore page: {other:?}"),
                }
            };
            assert_eq!((br.host_key.as_str(), br.host_name.as_str()), ("far", "Build"));
            assert!(client.say(&Ask::Show(vec![Page::Hosts])));
            wait("backup restore let go of", &mut || crate::backup::restore_page().is_none());
        }

        // Asked of the host: done there, answered, and the page said as
        // it stands now.
        assert!(client.say(&Ask::Do { id: 2, what: Do::Disconnect { host: "far".into() } }));
        // (Pages said before the pane ceased to show them may still be
        // on their way: not this ask's answer.)
        let answer = loop {
            match next("the answer") {
                Tell::Host(_) | Tell::Account(_) | Tell::Carry(_) | Tell::Repos(_) | Tell::Setup(_) | Tell::Move(_) | Tell::BackupRestore(_) => {}
                Tell::Done { id, .. } if id != 2 => {}
                other => break other,
            }
        };
        assert_eq!(answer, Tell::Done { id: 2 });
        let Tell::Hosts(hosts) = next("the hosts, the far one let go of") else { panic!("not the hosts") };
        let far = hosts.rows.iter().find(|h| h.key == "far").expect("the far host keeps its row");
        assert_eq!((far.light, far.state.as_str(), far.connects, far.disconnects), (Light::Off, "Disconnected", true, false), "{far:?}");
        assert_eq!(hub.state.lock().unwrap_or_else(|e| e.into_inner()).hosts["far"].conn_state, HostConnState::Disconnected);

        drop(client);
    }
}
