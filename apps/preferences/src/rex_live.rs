//! The link to a running Olo Rex Client: what its pane shows of the
//! hosts as they stand now (their connections, the ports, remote access,
//! diagnostics), and what its buttons ask of the app.
//!
//! The app holds the connections and says how they stand over its
//! manage socket (`olo-rex-manage`); here is what it last said, kept for
//! the pane's pages to draw from. A page says which of the app's pages
//! it draws ([`showing`], at each drawing: asked of the app only when
//! that changes), and the app says each as it stands, and again when it
//! stands otherwise: the pane is drawn again then, and at no other time.
//! Nothing is read or waited for on the window's thread.
//!
//! No Olo Rex Client running: [`there`] is false, the pages say so with
//! a button that opens it, and the runtime folder is watched for its
//! socket (no polling), so the pane fills in the moment the app is up.
//!
//! Two of the app's pages are of one host at a time, and are its own
//! records as they are: a far host's own page ([`host`]) and a host's Rex
//! server ([`server`]), drawn by the crate both programs build with
//! (`olo-rex-panels`). Which host each is of is asked here ([`show_host`],
//! [`show_server`]); the host's page is asked for again of an app that
//! comes back (its Rex server never: `gone`). An app
//! from before those pages (its `hello` says protocol 1) is asked for the
//! others alone; one of another build than this pane, whose records
//! don't read, is said to be so ([`Of::Other`]).
//!
//! Five more are the app's other windows of a host, which are windows of
//! this pane's now (`rex_account`, `rex_carry`, `rex_repos`,
//! `rex_add_host`, `rex_move`): a host's account, its agent settings
//! against this computer's, the person's repositories, a host being added
//! and set up, an account moved to another host. Each is asked of the app
//! for as long as its window is open ([`window_open`]), whatever section
//! the pane is on; an app from before them (protocol 2) is asked for none.

use std::{collections::HashMap, sync::OnceLock};

use olo_rex_manage::{Access, Ask, Client, Diagnostics, Do, Hosts, Page, Ports, Tell};
use olo_rex_panels::{
    account_panel::AccountDo,
    carry::CarryAsk,
    host_panel::HostDo,
    move_panel::MoveDo,
    moving::Move,
    records::{BackupRestoreDo, HostBackupRestorePage, HostPage, Managed},
    repos_panel::ReposAsk,
    server_panel::ServerAsk,
    setup::Setup,
    setup_panel::SetupAsk,
};
use olo_sync::Mutex;

/// One of the app's pages of a host, as it was last said.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Of<T> {
    /// Not said yet, or of no host.
    #[default]
    Nothing,
    Said(Box<T>),
    /// Said, in words this pane doesn't read: the app is of another
    /// build (one of the two was upgraded and the other still runs).
    Other,
}

impl<T: serde::de::DeserializeOwned> Of<T> {
    fn read(said: serde_json::Value) -> Of<T> {
        if said.is_null() {
            return Of::Nothing;
        }
        serde_json::from_value(said).map_or(Of::Other, |page| Of::Said(Box::new(page)))
    }
}

/// How something asked from a page went, as far as the app has said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    /// It couldn't be done: in a few words, and what went wrong.
    Problem(String, Option<String>),
    /// A word of how it went.
    Word(String),
}

#[derive(Default)]
struct Live {
    client: Option<Client>,
    /// Which connection this is: a word from one before it is nobody's.
    epoch: u64,
    /// The app's pages the pane draws now, as last told to the app.
    shows: Vec<Page>,
    hosts: Option<Hosts>,
    ports: Option<Ports>,
    access: Option<Access>,
    diagnostics: Option<Diagnostics>,
    /// The app's protocol, as its `hello` said (0: not said yet).
    protocol: u32,
    host: Of<HostPage>,
    server: Of<Managed>,
    /// The host the app was last asked to show the page of, and the one
    /// whose Rex server (and whether straight to its update).
    host_asked: Option<String>,
    /// The tab of that host's page asked for by name, until an app that
    /// has the page has been asked for it.
    host_tab: Option<String>,
    /// The window that selected the server, the host and whether to update.
    server_asked: Option<(olo_kit::WindowId, String, bool)>,
    /// The app's other windows of a host that are open here, by the page
    /// each draws ([`window_open`]): asked of the app while they are. (A
    /// page as many times as windows draw from it: the repositories'
    /// window reads a host's account too.)
    windows: Vec<Page>,
    account: Of<olo_rex_panels::account::Page>,
    carry: Of<olo_rex_panels::carry::Shown>,
    repos: Of<olo_rex_panels::repos_panel::Page>,
    setup: Of<Setup>,
    moving: Of<Move>,
    backup_restore: Of<HostBackupRestorePage>,
    /// The host whose account the app was last asked for, and whose
    /// agent settings: asked for again of an app that comes back.
    account_asked: Option<String>,
    carry_asked: Option<String>,
    backup_restore_asked: Option<String>,
    /// The host a move was asked to begin from before any app had said
    /// hello: asked once it has (and never again: a move is begun once).
    move_asked: Option<String>,
    /// Made-up pages of hosts, by their keys, and a made-up server
    /// ([`made_up`]).
    demo_hosts: HashMap<String, HostPage>,
    demo_server: Option<Managed>,
    demo_backup_restore: Option<HostBackupRestorePage>,
    /// Made-up pages of the other windows, each by the state it is in
    /// ([`made_up_windows`]).
    demo_windows: MadeUp,
    next: u64,
    /// The page each thing asked was asked from, and the last word of
    /// what was asked from each page.
    asks: HashMap<u64, Page>,
    said: HashMap<Page, Said>,
    /// The pages of windows whose last ask the app has taken up
    /// ([`taken`]).
    taken: Vec<Page>,
    /// The runtime folder watched for the app's socket, while no app
    /// answers and a page wants one.
    watch: Option<olo_kit::watch::Watch>,
    /// Made-up pages are shown ([`made_up`]): no app is looked for or
    /// asked; and whether one is to seem there.
    demo: Option<bool>,
}

static LIVE: OnceLock<Mutex<Live>> = OnceLock::new();

fn live() -> olo_sync::MutexGuard<'static, Live> {
    LIVE.get_or_init(|| {
        let mut live = Live::default();
        // Pictures and the lint: what an app would say, made up, and no
        // app looked for (`OLO_PREFS_DEMO_REX`: `away`, none running;
        // `signin`, `paired`, remote access at those steps; `problem`,
        // something asked that couldn't be done; anything else, as it
        // stands on an ordinary day). A test never speaks to the person's
        // own Olo Rex Client.
        let named = std::env::var("OLO_PREFS_DEMO_REX").ok().or_else(|| cfg!(test).then(String::new));
        if let Some(named) = named {
            made_up(&mut live, &named);
        }
        Mutex::new(live)
    })
    .lock()
    .unwrap_or_else(|e| e.into_inner())
}

fn redraw() {
    olo_kit::proxy().send(crate::Msg::Redraw);
    crate::rex_server::redraw();
    crate::rex_windows::redraw();
}

/// The app's pages that an app of `protocol` knows, of `pages`.
fn known(pages: &[Page], protocol: u32) -> Vec<Page> {
    pages.iter().copied().filter(|page| protocol >= page.since()).collect()
}

/// The pages asked of the app: what the pane's own page shows, and a
/// host's Rex server for as long as its window is open (it is a window
/// of its own beside the pane: left out, the app did root's work and
/// said nothing of it, and the window stood at "Asking Olo Rex Client…";
/// the made-up pages don't ask anybody, so only the pane and the app
/// together showed it: `tools/dev/rex-pane-check`).
fn asked_pages(live: &Live) -> Vec<Page> {
    let mut pages = known(&live.shows, live.protocol);
    if live.protocol >= 2 && live.server_asked.is_some() && !pages.contains(&Page::Server) {
        pages.push(Page::Server);
    }
    // (And each of the other windows of a host that is open.)
    for page in known(&live.windows, live.protocol) {
        if !pages.contains(&page) {
            pages.push(page);
        }
    }
    pages
}

/// Says `what` to the app, by an id of this side's own that nothing is
/// kept for (how it went shows on the page it is of).
fn say_do(live: &mut Live, what: Do) {
    live.next += 1;
    let id = live.next;
    if let Some(client) = &live.client {
        let _ = client.say(&Ask::Do { id, what });
    }
}

fn heard(epoch: u64, tell: Tell) {
    {
        let mut live = live();
        if live.epoch != epoch {
            return;
        }
        match tell {
            Tell::Hello { protocol, .. } => {
                // (An app that has a host's own pages: asked for them now,
                // and for the host each was of. One from before them is
                // asked for neither, and the pane says which it is.)
                live.protocol = protocol;
                if protocol >= 2 {
                    let shows = asked_pages(&live);
                    if let Some(client) = &live.client {
                        let _ = client.say(&Ask::Show(shows));
                    }
                    if let Some(host) = live.host_asked.clone() {
                        let tab = live.host_tab.take();
                        say_do(&mut live, Do::ShowHost { host: Some(host), tab });
                    }
                    if let Some((_, host, update)) = live.server_asked.clone() {
                        say_do(&mut live, Do::ShowServer { host: Some(host), update });
                    }
                }
                // (The windows of a host's account and of its agent
                // settings that are open: of that host again. Neither
                // signs anybody in: the host is asked how it stands.)
                if protocol >= 3 {
                    if let Some(host) = live.account_asked.clone().filter(|_| live.windows.contains(&Page::Account)) {
                        say_do(&mut live, Do::ShowAccount { host: Some(host) });
                    }
                    if let Some(host) = live.carry_asked.clone().filter(|_| live.windows.contains(&Page::Carry)) {
                        say_do(&mut live, Do::ShowCarry { host: Some(host) });
                    }
                    if let Some(host) = live.move_asked.take().filter(|_| live.windows.contains(&Page::Move)) {
                        say_do(&mut live, Do::ShowMove { host: Some(host) });
                    }
                }
                if protocol >= 4
                    && let Some(host) = live.backup_restore_asked.clone().filter(|_| live.windows.contains(&Page::BackupRestore))
                {
                    say_do(&mut live, Do::ShowBackupRestore { host: Some(host) });
                }
            }
            Tell::Host(said) => live.host = Of::read(said),
            Tell::Server(said) => live.server = Of::read(said),
            Tell::Account(said) => live.account = Of::read(said),
            Tell::Carry(said) => live.carry = Of::read(said),
            Tell::Repos(said) => live.repos = Of::read(said),
            Tell::Setup(said) => live.setup = Of::read(said),
            Tell::Move(said) => live.moving = Of::read(said),
            Tell::BackupRestore(said) => live.backup_restore = Of::read(said),
            Tell::Hosts(hosts) => live.hosts = Some(hosts),
            Tell::Ports(ports) => live.ports = Some(ports),
            Tell::Access(access) => live.access = Some(access),
            Tell::Diagnostics(diagnostics) => live.diagnostics = Some(diagnostics),
            // (Taken up: what it did shows on the page. A window that
            // waits on it is told: Add Host closes once its host is
            // taken.)
            Tell::Done { id } => {
                let Some(page) = live.asks.get(&id).copied().filter(|page| live.windows.contains(page)) else { return };
                if !live.taken.contains(&page) {
                    live.taken.push(page);
                }
            }
            Tell::Failed { id, title, why } => {
                let Some(page) = live.asks.get(&id).copied() else { return };
                live.said.insert(page, Said::Problem(title, why));
            }
            Tell::Said { id, text } => {
                let Some(page) = live.asks.get(&id).copied() else { return };
                live.said.insert(page, Said::Word(text));
            }
        }
    }
    redraw();
}

fn gone(epoch: u64) {
    {
        let mut live = live();
        if live.epoch != epoch {
            return;
        }
        // (The host whose page shows is asked for again of an app that
        // comes back. The host whose Rex server was looked after is not:
        // that would sign in to it as root with nobody having asked, as
        // the app's own window of it was never brought back after a
        // reload. Its window here closes instead.)
        // (The other windows that are open stay, and say the app isn't
        // running; a host's account and its agent settings are asked for
        // again of one that comes back. A move is the app's to show again:
        // its window closes with the server's.)
        *live = Live {
            epoch: live.epoch,
            shows: std::mem::take(&mut live.shows),
            next: live.next,
            host_asked: live.host_asked.take(),
            host_tab: live.host_tab.take(),
            windows: std::mem::take(&mut live.windows),
            account_asked: live.account_asked.take(),
            carry_asked: live.carry_asked.take(),
            backup_restore_asked: live.backup_restore_asked.take(),
            demo_windows: std::mem::take(&mut live.demo_windows),
            ..Live::default()
        };
        if !live.shows.is_empty() || !live.windows.is_empty() {
            wait_for_the_app(&mut live);
        }
    }
    crate::rex_server::app_gone();
    crate::rex_windows::app_gone();
    redraw();
}

/// The runtime folder watched for the app's socket to appear.
fn wait_for_the_app(live: &mut Live) {
    if live.watch.is_some() {
        return;
    }
    let socket = olo_rex_manage::socket_path();
    let Some(folder) = socket.parent().map(std::path::Path::to_path_buf) else { return };
    live.watch = olo_kit::watch::watch(vec![folder], move |changed| {
        // (That folder is everybody's: only the socket's own coming is news.)
        if changed.is_empty() || changed.contains(&socket) {
            let mut live = self::live();
            if live.client.is_none() && (!live.shows.is_empty() || !live.windows.is_empty()) && connect(&mut live) {
                drop(live);
                redraw();
            }
        }
    });
}

/// Connects, and says which pages are shown. False where no app answers.
fn connect(live: &mut Live) -> bool {
    live.epoch += 1;
    let epoch = live.epoch;
    let Some(client) = Client::connect(move |tell| heard(epoch, tell), move || gone(epoch)) else { return false };
    // (The pages every app has; a host's own once its hello has said it
    // has them.)
    live.protocol = 0;
    if !client.say(&Ask::Show(known(&live.shows, 0))) {
        return false;
    }
    live.client = Some(client);
    live.watch = None;
    true
}

/// The app's pages the pane draws now (none: the pane shows a page of
/// settings only, or has closed). Asked of the app when it isn't what was
/// last asked; the first time, the app is looked for.
pub fn showing(pages: &[Page]) {
    let mut live = live();
    if live.shows == pages || live.demo.is_some() {
        return;
    }
    live.shows = pages.to_vec();
    match &live.client {
        // (Where the app has gone, its reading thread says so, and the
        // app is waited for.)
        Some(client) => {
            let _ = client.say(&Ask::Show(asked_pages(&live)));
        }
        None if pages.is_empty() && live.windows.is_empty() => live.watch = None,
        None => {
            if !connect(&mut live) {
                wait_for_the_app(&mut live);
            }
        }
    }
}

/// Whether an Olo Rex Client answers.
pub fn there() -> bool {
    let live = live();
    live.demo.unwrap_or(live.client.is_some())
}

pub fn hosts() -> Option<Hosts> {
    live().hosts.clone()
}

pub fn ports() -> Option<Ports> {
    live().ports.clone()
}

pub fn access() -> Option<Access> {
    live().access.clone()
}

pub fn diagnostics() -> Option<Diagnostics> {
    live().diagnostics.clone()
}

/// The sidebar and the host page change together when Rex sends the host.
pub fn has_page(key: &str) -> bool {
    matches!(&live().host, Of::Said(page) if page.shown.key == key)
}

/// The page of the far host `key`, as the app last said it: nothing
/// until it has, and while its page is of another host.
pub fn host(key: &str) -> Of<HostPage> {
    match &live().host {
        Of::Said(page) if page.shown.key != key => Of::Nothing,
        said => said.clone(),
    }
}

/// The host whose page the pane shows from now (none: no far host's),
/// and the tab of it to show where one is asked for by name. Asked of
/// the app when it isn't what was last asked.
pub fn show_host(key: Option<&str>, tab: Option<&str>) {
    let mut live = live();
    let other = live.host_asked.as_deref() != key;
    if !other && tab.is_none() {
        return;
    }
    live.host_asked = key.map(str::to_owned);
    if live.demo.is_some() {
        if other {
            live.host = key.and_then(|key| live.demo_hosts.get(key).cloned()).map_or(Of::Nothing, |page| Of::Said(Box::new(page)));
        }
        if let (Some(tab), Of::Said(page)) = (tab.and_then(olo_rex_panels::records::tab_named), &mut live.host) {
            page.shown.tab = tab;
        }
        return;
    }
    if other {
        // (What was said of the one before isn't this one's.)
        live.host = Of::Nothing;
        live.host_tab = None;
    }
    if live.protocol >= 2 {
        say_do(&mut live, Do::ShowHost { host: key.map(str::to_owned), tab: tab.map(str::to_owned) });
    } else if let Some(tab) = tab {
        // (No app has answered yet: asked for with the host, once one
        // that has the page says hello.)
        live.host_tab = Some(tab.to_owned());
    }
}

/// What a button of the host's page asks, asked of the app.
pub fn host_do(what: &HostDo) {
    {
        let mut live = live();
        if live.demo.is_some() {
            if let Of::Said(page) = &mut live.host {
                match what {
                    HostDo::Tab(tab) => page.shown.tab = *tab,
                    HostDo::Backup(act) => {
                        if let Some(bp) = page.backup_page.as_mut()
                            && let Some(view) = bp.view.as_mut()
                        {
                            olo_diskbackup_ui::apply_settings_act(&mut view.settings, act);
                        }
                    }
                    _ => {}
                }
            }
            return;
        }
    }
    if let Ok(what) = serde_json::to_value(what) {
        ask(Page::Host, Do::Host(what));
    }
}

/// The Rex server looked after, as the app last said it.
pub fn server() -> Of<Managed> {
    live().server.clone()
}

/// The host whose Rex server is looked after from now, in its window
/// (`update`: straight to its update's question); none: the window has
/// closed. The app is asked to say the server's page for as long, and to
/// sign root in to that host; when the page is shown no more (by this
/// pane or anybody), the app lets go of the host and of root's
/// connection to it.
pub fn show_server(window: olo_kit::WindowId, key: Option<&str>, update: bool) {
    let mut live = live();
    // A previous window can finish closing after this one selected the same host.
    if key.is_none() && !matches!(live.server_asked, Some((owner, _, _)) if owner == window) {
        return;
    }
    live.server_asked = key.map(|key| (window, key.to_owned(), update));
    if live.demo.is_some() {
        live.server = live.demo_server.clone().filter(|_| key.is_some()).map_or(Of::Nothing, |managed| Of::Said(Box::new(managed)));
        return;
    }
    live.server = Of::Nothing;
    if live.protocol >= 2 {
        let shows = asked_pages(&live);
        if let Some(client) = &live.client {
            let _ = client.say(&Ask::Show(shows));
        }
        if let Some(key) = key {
            say_do(&mut live, Do::ShowServer { host: Some(key.to_owned()), update });
        }
    }
}

/// What the server's page asks, asked of the app.
pub fn server_ask(what: &ServerAsk) {
    {
        let mut live = live();
        if live.demo.is_some() {
            // (The made-up server: which of its pages shows is the one
            // thing of it a click changes.)
            if let (ServerAsk::Page(at), Of::Said(managed)) = (what, &mut live.server)
                && let Some(page) = olo_rex_panels::records::Page::ALL.get(*at)
            {
                managed.page = *page;
            }
            return;
        }
    }
    if let Ok(what) = serde_json::to_value(what) {
        ask(Page::Server, Do::Server(what));
    }
}

// ---- The app's other windows of a host

/// A window that draws `page` opened here: the app is asked for the page
/// from now, whatever the pane itself shows (the app is looked for where
/// none answers yet).
pub fn window_open(page: Page) {
    let mut live = live();
    let first = !live.windows.contains(&page);
    live.windows.push(page);
    if live.demo.is_some() {
        // (Made-up pages: the ones that are of no host in particular
        // are there as their window opens, at the state it is set to.)
        let made = &live.demo_windows;
        match page {
            Page::Repos => live.repos = Of::Said(Box::new(made.pages.repos.clone())),
            Page::Setup => live.setup = made.pages.setup.get(&made.setup).cloned().map_or(Of::Nothing, |page| Of::Said(Box::new(page))),
            Page::Move => live.moving = made.pages.moving.get(&made.moving).cloned().map_or(Of::Nothing, |page| Of::Said(Box::new(page))),
            _ => {}
        }
        return;
    }
    if !first {
        return;
    }
    match &live.client {
        Some(client) => {
            let _ = client.say(&Ask::Show(asked_pages(&live)));
        }
        None => {
            if !connect(&mut live) {
                wait_for_the_app(&mut live);
            }
        }
    }
}

/// [`window_open`], unless the window is open already (`open`): a
/// window asked for again is still one window.
pub fn window_open_once(page: Page, open: impl FnOnce() -> bool) {
    if !open() {
        window_open(page);
    }
}

/// Whether the app has taken up what was last asked from `page`'s
/// window (and said nothing against it).
pub fn taken(page: Page) -> bool {
    live().taken.contains(&page)
}

/// That window closed: the page is asked for no more, and the app lets
/// go of what it was of when nobody shows it.
pub fn window_closed(page: Page) {
    let mut live = live();
    if let Some(at) = live.windows.iter().position(|open| *open == page) {
        live.windows.remove(at);
    }
    if live.windows.contains(&page) {
        return;
    }
    match page {
        Page::Account => (live.account, live.account_asked) = (Of::Nothing, None),
        Page::Carry => (live.carry, live.carry_asked) = (Of::Nothing, None),
        Page::Setup => live.setup = Of::Nothing,
        Page::Move => (live.moving, live.move_asked) = (Of::Nothing, None),
        Page::BackupRestore => (live.backup_restore, live.backup_restore_asked) = (Of::Nothing, None),
        _ => {}
    }
    live.said.remove(&page);
    live.taken.retain(|taken| *taken != page);
    if live.demo.is_none() {
        if let Some(client) = &live.client {
            let _ = client.say(&Ask::Show(asked_pages(&live)));
        } else if live.shows.is_empty() && live.windows.is_empty() {
            live.watch = None;
        }
    }
}

/// Whether the app that answers is one from before `page` was said (it
/// runs on from before an upgrade): it has nothing of it for the window.
pub fn from_before(page: Page) -> bool {
    let live = live();
    live.demo.is_none() && live.client.is_some() && live.protocol != 0 && live.protocol < page.since()
}

/// A host's account, as the app last said it.
pub fn account() -> Of<olo_rex_panels::account::Page> {
    live().account.clone()
}

/// The host whose account its window is of from now.
pub fn show_account(key: &str) {
    let mut live = live();
    if live.account_asked.as_deref() != Some(key) {
        live.account = Of::Nothing;
    }
    live.account_asked = Some(key.to_owned());
    if live.demo.is_some() {
        live.account = live.demo_windows.pages.account.get(&live.demo_windows.account).cloned().map_or(Of::Nothing, |page| Of::Said(Box::new(page)));
        return;
    }
    if live.protocol >= 3 {
        say_do(&mut live, Do::ShowAccount { host: Some(key.to_owned()) });
    }
}

/// What a button of the account's window asks, asked of the app.
pub fn account_do(what: &AccountDo) {
    if let Ok(what) = serde_json::to_value(what) {
        ask(Page::Account, Do::Account(what));
    }
}

/// A host's agent settings against this computer's, as the app last
/// said them.
pub fn carry() -> Of<olo_rex_panels::carry::Shown> {
    live().carry.clone()
}

/// The host whose agent settings their window compares from now.
pub fn show_carry(key: &str) {
    let mut live = live();
    if live.carry_asked.as_deref() != Some(key) {
        live.carry = Of::Nothing;
    }
    live.carry_asked = Some(key.to_owned());
    if live.demo.is_some() {
        live.carry = live.demo_windows.pages.carry.get(&live.demo_windows.carry).cloned().map_or(Of::Nothing, |page| Of::Said(Box::new(page)));
        return;
    }
    if live.protocol >= 3 {
        say_do(&mut live, Do::ShowCarry { host: Some(key.to_owned()) });
    }
}

/// What the agent settings' window asks, asked of the app.
pub fn carry_ask(what: &CarryAsk) {
    {
        let mut live = live();
        if live.demo.is_some() {
            // (The made-up page: which tab and which preview show are
            // the things of it a click changes.)
            if let Of::Said(shown) = &mut live.carry {
                match what {
                    CarryAsk::Tab(tab) => shown.tab = *tab,
                    CarryAsk::SetPreviewResult(result) => shown.preview_result = *result,
                    _ => {}
                }
            }
            return;
        }
    }
    if let Ok(what) = serde_json::to_value(what) {
        ask(Page::Carry, Do::Carry(what));
    }
}

/// The person's repositories, as the app last said them.
pub fn repos() -> Of<olo_rex_panels::repos_panel::Page> {
    live().repos.clone()
}

/// What the repositories' window asks, asked of the app.
pub fn repos_ask(what: &ReposAsk) {
    {
        let mut live = live();
        if live.demo.is_some() {
            if let (ReposAsk::Set(repos), Of::Said(page)) = (what, &mut live.repos) {
                page.repos = repos.clone();
            }
            return;
        }
    }
    if let Ok(what) = serde_json::to_value(what) {
        ask(Page::Repos, Do::Repos(what));
    }
}

/// The host being added and set up, as the app last said it (nothing:
/// none is, and the window shows its form).
pub fn setup() -> Of<Setup> {
    live().setup.clone()
}

/// What the Add Host window asks, asked of the app.
pub fn setup_ask(what: &SetupAsk) {
    if let Ok(what) = serde_json::to_value(what) {
        ask(Page::Setup, Do::Setup(what));
    }
}

/// The move under way, as the app last said it.
pub fn moving() -> Of<Move> {
    live().moving.clone()
}

/// A move of the account on the host `key` is begun where none is under
/// way (none given: the one under way is the window's).
pub fn show_move(key: Option<&str>) {
    let mut live = live();
    if live.demo.is_some() {
        return;
    }
    let Some(key) = key else { return };
    if live.protocol >= 3 {
        drop(live);
        ask(Page::Move, Do::ShowMove { host: Some(key.to_owned()) });
    } else {
        // (No app has said hello yet: asked once one has.)
        live.move_asked = Some(key.to_owned());
    }
}

/// What a button of the move's window asks, asked of the app.
pub fn move_do(what: &MoveDo) {
    if let Ok(what) = serde_json::to_value(what) {
        ask(Page::Move, Do::Move(what));
    }
}

/// Live state of a far host's Restore window, as the app last said it.
pub fn backup_restore() -> Of<HostBackupRestorePage> {
    live().backup_restore.clone()
}

/// Ask the app to open/focus the Host Restore session for `key`.
pub fn show_backup_restore(key: &str) {
    let mut live = live();
    if live.backup_restore_asked.as_deref() != Some(key) {
        live.backup_restore = Of::Nothing;
    }
    live.backup_restore_asked = Some(key.to_owned());
    if live.demo.is_some() {
        live.backup_restore = live.demo_backup_restore.clone().map_or(Of::Nothing, |p| Of::Said(Box::new(p)));
        return;
    }
    if live.protocol >= 4 {
        say_do(&mut live, Do::ShowBackupRestore { host: Some(key.to_owned()) });
    }
}

/// Send an action from Preferences' Host Restore window to Olo Rex Client.
pub fn backup_restore_do(what: &BackupRestoreDo) {
    {
        let mut live = live();
        if live.demo.is_some() {
            if let Of::Said(page) = &mut live.backup_restore {
                match what {
                    BackupRestoreDo::SelectSnapshot { id } => {
                        page.selected_snapshot = Some(id.clone());
                    }
                    BackupRestoreDo::ListDir { path } => {
                        page.dir = path.clone();
                    }
                    BackupRestoreDo::Up => {
                        let parent = std::path::Path::new(&page.dir).parent().map(|p| p.display().to_string()).unwrap_or_else(|| "/".into());
                        page.dir = parent;
                    }
                    BackupRestoreDo::CancelConfirm => page.confirm_replace = None,
                    _ => {}
                }
            }
            return;
        }
    }
    if let Ok(what) = serde_json::to_value(what) {
        ask(Page::BackupRestore, Do::BackupRestore(what));
    }
}

/// Whether the app that answers is one from before a host's own pages
/// were said (it runs on from before an upgrade): it has nothing of them
/// for this pane, and is to be opened again.
pub fn from_before_host_pages() -> bool {
    let live = live();
    live.demo.is_none() && live.client.is_some() && live.protocol == 1
}

/// Asks the app for `what`, from `page`: what was last said of something
/// asked there goes, and how this goes is [`said`] of that page.
pub fn ask(page: Page, what: Do) {
    let mut live = live();
    if live.demo.is_some() {
        return;
    }
    live.next += 1;
    let id = live.next;
    live.said.remove(&page);
    live.taken.retain(|taken| *taken != page);
    if live.asks.len() >= 64 {
        let oldest = live.asks.keys().copied().min();
        if let Some(oldest) = oldest {
            live.asks.remove(&oldest);
        }
    }
    live.asks.insert(id, page);
    let sent = live.client.as_ref().is_some_and(|client| client.say(&Ask::Do { id, what }));
    if !sent {
        live.said.insert(page, Said::Problem(olo_kit::words::tr("Olo Rex Client isn’t running").into(), None));
    }
}

/// The last word of what was asked from `page`, if the app said one.
pub fn said(page: Page) -> Option<Said> {
    live().said.get(&page).cloned()
}

/// What was last said of something asked from `page` is no longer
/// shown: another host or port is chosen there, and it was of the one
/// before.
pub fn forget(page: Page) {
    live().said.remove(&page);
}

/// Opens Olo Rex Client (the pages fill in when it is up).
pub fn open_the_app() {
    if let Err(e) = olo_xdg::spawn_detached("olo-rex") {
        tracing::warn!("olo-rex: {e}");
    }
}

/// The copies of what the app's demo says of its far hosts' pages, by
/// their keys, and of one's Rex server (`tools/dev/rex-pages` writes
/// them).
fn made_up_pages() -> (serde_json::Result<HashMap<String, HostPage>>, serde_json::Result<Managed>) {
    let read = |copy: &str| serde_json::from_str::<serde_json::Value>(copy).map(as_of_now);
    (read(include_str!("../fixtures/rex-hosts.json")).and_then(serde_json::from_value), read(include_str!("../fixtures/rex-server.json")).and_then(serde_json::from_value))
}

/// Made-up pages of the app's other windows of a host, each by the state
/// it is in (`fixtures/rex-windows.json`: what the app's demo says at
/// each of its made-up states, written by `tools/dev/rex-pages`), and the
/// state each window shows: the pictures' (`OLO_PREFS_DEMO_REX_ACCOUNT`
/// and its like, a state's name) and the lint's ([`made_up_state`]).
#[derive(Default)]
struct MadeUp {
    pages: MadeUpPages,
    account: String,
    carry: String,
    setup: String,
    moving: String,
}

#[derive(Default, serde::Deserialize)]
struct MadeUpPages {
    account: HashMap<String, olo_rex_panels::account::Page>,
    carry: HashMap<String, olo_rex_panels::carry::Shown>,
    repos: olo_rex_panels::repos_panel::Page,
    setup: HashMap<String, Setup>,
    #[serde(rename = "move")]
    moving: HashMap<String, Move>,
}

fn made_up_windows() -> serde_json::Result<MadeUpPages> {
    serde_json::from_str::<serde_json::Value>(include_str!("../fixtures/rex-windows.json")).map(as_of_now).and_then(serde_json::from_value)
}

/// The state the made-up page of `page`'s window is in from now (the
/// layout lint's, which draws each window at each of its states): the
/// name of one of the app's demo states; one there is no page of shows
/// what the window shows with nothing said (Add Host's form).
#[cfg(test)]
pub(crate) fn made_up_state(page: Page, state: &str) {
    let mut live = live();
    let made = &mut live.demo_windows;
    match page {
        Page::Account => made.account = state.to_owned(),
        Page::Carry => made.carry = state.to_owned(),
        Page::Setup => made.setup = state.to_owned(),
        Page::Move => made.moving = state.to_owned(),
        _ => {}
    }
}

/// The states there is a made-up page of, for `page`'s window.
#[cfg(test)]
pub(crate) fn made_up_states(page: Page) -> Vec<String> {
    let live = live();
    let pages = &live.demo_windows.pages;
    let mut states: Vec<String> = match page {
        Page::Account => pages.account.keys().cloned().collect(),
        Page::Carry => pages.carry.keys().cloned().collect(),
        Page::Setup => pages.setup.keys().cloned().collect(),
        Page::Move => pages.moving.keys().cloned().collect(),
        _ => Vec::new(),
    };
    states.sort();
    states
}

/// The moment the copies say they were made at: `tools/dev/rex-pages`
/// writes every time in them as if it had asked the app then (so the
/// files are the same from one run to the next), and they are read here
/// as if it were now: a folder in step 90 seconds ago stays so, and a
/// server stays up for as long as the demo says, whenever the page is
/// drawn. (The times are the records' `SystemTime`s, in seconds, and
/// the moment root last looked at a host, `read`, in milliseconds.)
const MADE_UP_AT: u64 = 1_790_000_000;

fn as_of_now(mut said: serde_json::Value) -> serde_json::Value {
    fn moved(said: &mut serde_json::Value, since: u64) {
        match said {
            serde_json::Value::Object(all) => {
                for (key, value) in all.iter_mut() {
                    match (key.as_str(), value.as_u64()) {
                        ("secs_since_epoch", Some(at)) => *value = (at + since).into(),
                        ("read", Some(at)) => *value = (at + since * 1000).into(),
                        _ => moved(value, since),
                    }
                }
            }
            serde_json::Value::Array(all) => all.iter_mut().for_each(|value| moved(value, since)),
            _ => {}
        }
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    moved(&mut said, now.saturating_sub(MADE_UP_AT));
    said
}

/// Made-up pages (`OLO_PREFS_DEMO_REX`): what an app would say of a few
/// hosts and ports. Nothing is asked of anybody.
fn made_up(live: &mut Live, named: &str) {
    use olo_kit::words::of_said;
    use olo_rex_manage::{HostRow, Light, PortKind, PortRow, Step};
    let host = |key: &str, name: &str, address: &str, light: Light, state: &str, line: &str, trouble: Option<&str>| HostRow {
        sessions: (key == "dev-box").then_some(3),
        forwards: matches!(key, "dev-box" | "build").then_some(1),
        key: key.into(),
        name: name.into(),
        address: address.into(),
        light,
        state: of_said(state),
        trouble: trouble.map(str::to_owned),
        local: key == "local",
        connects: matches!(light, Light::Off | Light::Down),
        disconnects: matches!(light, Light::On | Light::Waiting),
        far: key != "local",
        managed: key != "local",
        line: if key == "dev-box" {
            format!("{} {}", olo_kit::words::count(3, "1 session there.", "{n} sessions there."), olo_kit::words::count(1, "1 port forwarded here.", "{n} ports forwarded here."))
        } else {
            of_said(line)
        },
    };
    let port = |kind: PortKind, port: &str, here: &str, program: &str, host: &str, made: &str, kept: bool, light: Light, state: &str, line: &str| PortRow {
        kind,
        port: port.into(),
        here: here.into(),
        program: program.into(),
        host: if host == "This computer" { of_said(host) } else { host.into() },
        made: of_said(made),
        kept,
        light,
        state: of_said(state),
        line: of_said(line),
        trouble: None,
    };
    if named == "away" {
        live.demo = Some(false);
        return;
    }
    // (A far host's own page and a Rex server: what Olo Rex Client's own
    // demo says of its made-up hosts, copied by `tools/dev/rex-pages`,
    // which asks it as this pane does. Never written by hand; the rows
    // here are those hosts, so the list and the pages agree.)
    let (hosts, server) = made_up_pages();
    live.demo_hosts = hosts.unwrap_or_default();
    enrich_demo_backups(&mut live.demo_hosts, &mut live.demo_backup_restore);
    live.demo_server = server.ok();
    let state = |var: &str, plain: &str| std::env::var(var).ok().filter(|state| !state.is_empty()).unwrap_or_else(|| plain.to_owned());
    live.demo_windows = MadeUp {
        pages: made_up_windows().unwrap_or_default(),
        account: state("OLO_PREFS_DEMO_REX_ACCOUNT", "plain"),
        carry: state("OLO_PREFS_DEMO_REX_CARRY", "plain"),
        // (No state: Add Host's form, and no move.)
        setup: state("OLO_PREFS_DEMO_REX_SETUP", ""),
        moving: state("OLO_PREFS_DEMO_REX_MOVE", "confirm"),
    };
    live.hosts = Some(Hosts {
        rows: vec![
            host("local", "This computer", "Local", Light::On, "Connected", "Rex’s own server. It can’t be disconnected or removed.", None),
            host("dev-box", "dev-box", "you@dev-box.example", Light::On, "Connected", "", None),
            host("build", "build", "you@build.example", Light::Waiting, "Connecting…", "1 forwarded port is waiting.", None),
            host("nas", "nas", "nas.ts.net", Light::Off, "Disconnected", "Sessions there keep running.", None),
            host("staging", "staging", "deploy@staging.example:2222", Light::Down, "Failed", "", Some("Permission denied: the host rejected all the keys your SSH agent offered.")),
        ],
    });
    live.ports = Some(Ports {
        rows: vec![
            port(
                PortKind::Forwarded { id: "f1".into(), local_port: 49152, failed: false },
                "5432",
                "49152",
                "",
                "dev-box",
                "You",
                true,
                Light::On,
                "Forwarded",
                "Forwarded by you. Rex sets it up again when it restarts; Stop removes it.",
            ),
            port(
                PortKind::Forwarded { id: "f2".into(), local_port: 8080, failed: false },
                "8080",
                "8080",
                "",
                "build",
                "Agent",
                true,
                Light::Waiting,
                "Waiting for host",
                "Made with olo forward. Rex sets it up again when it restarts; Stop removes it.",
            ),
            port(
                PortKind::Listening { host_key: "dev-box".into(), session_id: "s1".into(), port: 3000, here: false },
                "3000",
                "",
                "node",
                "dev-box",
                "",
                false,
                Light::On,
                "Listening",
                "A program in a pane listens on it there. Forward and Open brings it here.",
            ),
            port(
                PortKind::Listening { host_key: "local".into(), session_id: "s0".into(), port: 5173, here: true },
                "5173",
                "5173",
                "vite",
                "This computer",
                "",
                false,
                Light::On,
                "Listening",
                "A program in a pane listens on it on this computer.",
            ),
        ],
        from: vec![("dev-box".into(), "dev-box".into())],
    });
    let access = |on: bool, light: Light, stands: &str, step: Step| Access { known: true, on, light, stands: of_said(stands), step };
    live.access = Some(match named {
        "signin" => access(true, Light::Waiting, "Waiting for you to sign in…", Step::SignIn(Some("https://login.tailscale.example/a/1f2e3d4c5b6a".into()))),
        "paired" => access(true, Light::On, "Your other devices on Tailscale can reach these sessions.", Step::Pair("https://this-computer.tail1234.ts.example".into())),
        _ => access(false, Light::Off, "Only this computer can reach these sessions.", Step::Off),
    });
    live.diagnostics = Some(Diagnostics {
        rows: [
            ("Server:", "0.1.0-preview.23 (commit 1a2b3c4, API rev 7)"),
            ("Process:", "PID 3535"),
            ("Instance:", "5192690f-3d26-4d58-b9a8-08d26162f950"),
            ("Sessions:", "4 on this server"),
            ("Hosts:", "5 configured"),
            ("Listeners:", "unix:///run/user/1000/rex/server.sock"),
            ("SSH agent:", "3 keys, at /run/user/1000/olo-keys/agent.sock"),
            ("VT engine:", "libghostty-vt (12 live panes)"),
            ("Memory:", "18.4 MiB of resident grid pages"),
            ("Kitty images:", "None"),
        ]
        .into_iter()
        .map(|(label, value)| (label.to_owned(), value.to_owned()))
        .collect(),
        version_info: "Olo Rex Client 0.1.0\nRex server 0.1.0-preview.23 (commit 1a2b3c4, API rev 7)".into(),
        debug_info: "Olo Rex Client 0.1.0".into(),
    });
    if named == "problem" {
        live.said.insert(Page::Ports, Said::Problem("Couldn’t forward the port".into(), Some("Port 8080 is taken on this computer by another program.".into())));
    }
    live.demo = Some(true);
}

/// Populate demo `BackupStands`, `HostBackupPage`, and `HostBackupRestorePage`
/// on made-up hosts (`OLO_PREFS_DEMO_REX_BACKUP`: `active` (default), `welcome`,
/// `welcome_none`, `stopped`, `backing_up`, `error`) so `ui-lint` and headless
/// screenshots verify every Backups tab and Host Restore state cleanly.
fn enrich_demo_backups(hosts: &mut HashMap<String, HostPage>, restore: &mut Option<HostBackupRestorePage>) {
    use olo_diskbackup::{
        drive::About,
        host::{ProbeStatus, RestoreEntry, VERSION, View, Where},
    };
    use olo_diskbackup_ui::DriveChoices;
    use olo_protocol::diskbackup::{Check, Doing, Last, Progress, Settings, SnapshotInfo, Stage, State, Target, Tidied};
    use olo_rex_panels::records::{BackupStands, HostBackupPage};

    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1_796_250_000, |d| d.as_secs() as i64);
    let mode = std::env::var("OLO_PREFS_DEMO_REX_BACKUP").unwrap_or_default();
    let choices =
        if mode == "welcome_none" { DriveChoices { accounts: Vec::new(), others: 1 } } else { DriveChoices { accounts: vec!["ben@example.com".into(), "work@example.com".into()], others: 0 } };

    let ok_check =
        Check { time: now - 18 * 60, full: false, problems: Vec::new(), files: Vec::new(), files_affected: 0, bytes_read: 64 * 1024 * 1024, by_checksum: 280, sampled: 8, seconds: 4.2, error: None };
    let snapshots = vec![
        SnapshotInfo {
            id: "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".into(),
            time: now - 18 * 60,
            files: 12_480,
            bytes: 3_420_000_000,
            new_files: 14,
            changed_files: 27,
            new_bytes: 28_400_000,
            stored_bytes: 11_900_000,
            seconds: 14.3,
            unreadable: 0,
            check: Some(ok_check.clone()),
        },
        SnapshotInfo {
            id: "b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3".into(),
            time: now - 78 * 60,
            files: 12_456,
            bytes: 3_401_000_000,
            new_files: 8,
            changed_files: 19,
            new_bytes: 11_200_000,
            stored_bytes: 4_800_000,
            seconds: 9.8,
            unreadable: 0,
            check: Some(Check { time: now - 78 * 60, ..ok_check.clone() }),
        },
        SnapshotInfo {
            id: "c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4".into(),
            time: now - 26 * 3600,
            files: 12_210,
            bytes: 3_310_000_000,
            new_files: 42,
            changed_files: 61,
            new_bytes: 94_500_000,
            stored_bytes: 38_200_000,
            seconds: 28.4,
            unreadable: 0,
            check: Some(Check { time: now - 26 * 3600, full: true, ..ok_check.clone() }),
        },
    ];

    let drive_target = Target::GoogleDrive { account: "ben@example.com".into(), folder: "1demoFolderIdOloBackup".into() };
    let base_settings = Settings {
        enabled: true,
        target: drive_target.clone(),
        paths: vec!["~".into(), "/etc/nginx".into()],
        excludes: vec!["~/scratch".into(), "*.iso".into()],
        key_in_passwords: true,
        on_battery: true,
        wired_only: false,
        in_deskbar: false,
        ..Settings::default()
    };

    if let Some(dev) = hosts.get_mut("dev-box") {
        dev.stands.carries.backup = true;
        match mode.as_str() {
            "welcome" | "welcome_none" => {
                dev.stands.backup = Some(Ok(BackupStands::default()));
                dev.backup_page = Some(HostBackupPage { view: None, where_: None, drive_choices: choices.clone(), busy: false, note: None });
            }
            "stopped" => {
                dev.stands.backup = Some(Ok(BackupStands { installed: true, running: false, current: true, speaks: true, status: None }));
                dev.backup_page = Some(HostBackupPage { view: None, where_: None, drive_choices: choices.clone(), busy: false, note: None });
            }
            "backing_up" => {
                let state = State {
                    pid: 4120,
                    doing: Doing::BackingUp,
                    progress: Some(Progress {
                        started: now - 42,
                        files: 6_140,
                        bytes: 1_640_000_000,
                        new_bytes: 84_200_000,
                        uploaded: 41_800_000,
                        current: "/home/dev/src/olo/crates/diskbackup/src/repo.rs".into(),
                        total_files: 12_480,
                        total_bytes: 3_420_000_000,
                        estimated: true,
                        stage: Stage::Reading,
                        ..Default::default()
                    }),
                    last_ok: Some(now - 78 * 60),
                    snapshots: snapshots.len() as u32,
                    size: Some(4_180_000_000),
                    target: drive_target.describe(),
                    ..Default::default()
                };
                dev.stands.backup = Some(Ok(BackupStands {
                    installed: true,
                    running: true,
                    current: true,
                    speaks: true,
                    status: Some(ProbeStatus {
                        version: VERSION,
                        pid: 4120,
                        enabled: true,
                        target: drive_target.clone(),
                        doing: Doing::BackingUp,
                        last_ok: Some(now - 78 * 60),
                        last_error: None,
                        snapshots: snapshots.len() as u32,
                        progress_pct: Some(48),
                        ..Default::default()
                    }),
                }));
                dev.backup_page = Some(HostBackupPage {
                    view: Some(View {
                        version: VERSION,
                        host: "dev-box".into(),
                        home: "/home/dev".into(),
                        settings: base_settings.clone(),
                        state,
                        snapshots: snapshots.clone(),
                        snapshots_read: true,
                        restore: None,
                    }),
                    where_: Some(Ok(Where::Drive(About { email: "ben@example.com".into(), used: 312_000_000_000, limit: Some(2_000_000_000_000) }))),
                    drive_choices: choices.clone(),
                    busy: false,
                    note: None,
                });
            }
            "error" => {
                let state = State {
                    pid: 4120,
                    doing: Doing::Idle,
                    last: Some(Last { time: now - 5 * 60, error: Some("Google Drive returned 503 Service Unavailable".into()), ..Default::default() }),
                    last_ok: Some(now - 78 * 60),
                    next: Some(now + 55 * 60),
                    snapshots: snapshots.len() as u32,
                    size: Some(4_180_000_000),
                    target: drive_target.describe(),
                    ..Default::default()
                };
                dev.stands.backup = Some(Ok(BackupStands {
                    installed: true,
                    running: true,
                    current: true,
                    speaks: true,
                    status: Some(ProbeStatus {
                        version: VERSION,
                        pid: 4120,
                        enabled: true,
                        target: drive_target.clone(),
                        doing: Doing::Idle,
                        last_ok: Some(now - 78 * 60),
                        last_error: Some("Google Drive returned 503 Service Unavailable".into()),
                        snapshots: snapshots.len() as u32,
                        progress_pct: None,
                        ..Default::default()
                    }),
                }));
                dev.backup_page = Some(HostBackupPage {
                    view: Some(View {
                        version: VERSION,
                        host: "dev-box".into(),
                        home: "/home/dev".into(),
                        settings: base_settings.clone(),
                        state,
                        snapshots: snapshots.clone(),
                        snapshots_read: true,
                        restore: None,
                    }),
                    where_: Some(Err("Google Drive returned 503 Service Unavailable".into())),
                    drive_choices: choices.clone(),
                    busy: false,
                    note: None,
                });
            }
            _ => {
                let state = State {
                    pid: 4120,
                    doing: Doing::Idle,
                    last: Some(Last {
                        time: now - 18 * 60,
                        error: None,
                        files: 12_480,
                        bytes: 3_420_000_000,
                        new_files: 14,
                        changed_files: 27,
                        new_bytes: 28_400_000,
                        uploaded: 11_900_000,
                        seconds: 14.3,
                        unreadable: 0,
                        check: Some(ok_check.clone()),
                    }),
                    last_ok: Some(now - 18 * 60),
                    next: Some(now + 42 * 60),
                    tidied: Some(Tidied { time: now - 4 * 3600, error: None, forgotten: 2, freed: 46_000_000 }),
                    snapshots: snapshots.len() as u32,
                    size: Some(4_180_000_000),
                    target: drive_target.describe(),
                    ..Default::default()
                };
                dev.stands.backup = Some(Ok(BackupStands {
                    installed: true,
                    running: true,
                    current: true,
                    speaks: true,
                    status: Some(ProbeStatus {
                        version: VERSION,
                        pid: 4120,
                        enabled: true,
                        target: drive_target.clone(),
                        doing: Doing::Idle,
                        last_ok: Some(now - 18 * 60),
                        last_error: None,
                        snapshots: snapshots.len() as u32,
                        progress_pct: None,
                        ..Default::default()
                    }),
                }));
                dev.backup_page = Some(HostBackupPage {
                    view: Some(View {
                        version: VERSION,
                        host: "dev-box".into(),
                        home: "/home/dev".into(),
                        settings: base_settings,
                        state,
                        snapshots: snapshots.clone(),
                        snapshots_read: true,
                        restore: None,
                    }),
                    where_: Some(Ok(Where::Drive(About { email: "ben@example.com".into(), used: 312_000_000_000, limit: Some(2_000_000_000_000) }))),
                    drive_choices: choices,
                    busy: false,
                    note: None,
                });
            }
        }
    }

    *restore = Some(HostBackupRestorePage {
        host_key: "dev-box".into(),
        host_name: "dev-box".into(),
        home: "/home/dev".into(),
        selected_snapshot: snapshots.first().map(|s| s.id.clone()),
        snapshots,
        dir: "/home/dev/src".into(),
        entries: vec![
            RestoreEntry { name: "olo".into(), is_dir: true, size: 0, mtime: (now - 20 * 60) * 1_000_000_000 },
            RestoreEntry { name: "jato".into(), is_dir: true, size: 0, mtime: (now - 3 * 3600) * 1_000_000_000 },
            RestoreEntry { name: "notes.md".into(), is_dir: false, size: 18_420, mtime: (now - 24 * 60) * 1_000_000_000 },
            RestoreEntry { name: "deploy.toml".into(), is_dir: false, size: 2_890, mtime: (now - 2 * 3600) * 1_000_000_000 },
        ],
        loading: false,
        status: (String::new(), false),
        restoring: false,
        confirm_replace: None,
    });
}

#[cfg(test)]
mod tests {
    /// The pane's lint and its pictures draw a far host's page from
    /// copies of what the app's demo says (`fixtures/`). A record that
    /// changes shape without the copies written again would leave them
    /// drawing no far host's page at all, and passing: this says so, and
    /// how to write them again.
    #[test]
    fn the_made_up_pages_of_a_host_are_read() {
        let (hosts, server) = super::made_up_pages();
        let hosts = hosts.expect("fixtures/rex-hosts.json isn't a far host's pages as crates/rex-panels has them now: tools/dev/rex-pages writes it again");
        for key in ["dev-box", "build", "nas", "staging"] {
            assert_eq!(hosts.get(key).map(|page| page.shown.key.as_str()), Some(key), "no page of the made-up host {key}: tools/dev/rex-pages writes them again");
        }
        // (Its Tweaks tab is drawn from what root found of the machine.)
        assert!(hosts["dev-box"].tweaks.as_ref().is_some_and(|tweaks| tweaks.server.is_some()), "dev-box's page has nothing of its settings as root found them");
        let server = server.expect("fixtures/rex-server.json isn't a Rex server as crates/rex-panels has it now: tools/dev/rex-pages writes it again");
        assert!(server.server.is_some(), "the made-up Rex server hasn't been looked at");
        // And as of now, whenever they were written: a folder the demo
        // says was in step minutes ago is so here (not "3 weeks ago" in
        // every picture after), and the moment root looked is one this
        // program's clock has (how long a service has run is counted on
        // from it: without it the server's page says less, and is laid
        // out otherwise than the page the lint is for).
        let last = hosts["dev-box"].stands.kept.iter().filter_map(|kept| kept.last).map(|(at, ..)| at).max().expect("dev-box keeps folders in step");
        let ago = std::time::SystemTime::now().duration_since(last).expect("a time gone by");
        assert!(ago < std::time::Duration::from_secs(3600), "a folder in step {ago:?} ago: the copies' times aren't read as of now");
        assert!(server.read.is_some(), "when root last looked isn't a moment of this clock's");
        // The other windows of a host, each at the states their lint and
        // their pictures draw: read as this build's records, and none
        // missing (an empty copy would lint nothing, and pass).
        let windows = super::made_up_windows().expect("fixtures/rex-windows.json isn't the windows' pages as crates/rex-panels has them now: tools/dev/rex-pages writes it again");
        for state in ["plain", "new", "ready", "asking", "doing", "failed", "cloning", "clonefailed", "copying", "copyfailed"] {
            assert_eq!(windows.account.get(state).map(|page| page.shown.key.as_str()), Some("dev-box"), "no account page at {state}");
        }
        for state in ["plain", "multi", "merged", "remembered", "empty"] {
            assert!(windows.carry.contains_key(state), "no agent settings at {state}");
        }
        for state in ["looking", "confirm", "root", "key", "working", "failed", "unsupported"] {
            assert!(windows.setup.contains_key(state), "no host being set up at {state}");
        }
        for state in ["choosing", "looking", "confirm", "refused", "copying", "switching", "done", "failed", "went-back"] {
            assert!(windows.moving.contains_key(state), "no move at {state}");
        }
        assert!(!windows.repos.repos.is_empty(), "no repositories");
    }
}
