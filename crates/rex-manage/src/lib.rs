//! What Olo Rex Client says of its hosts, and what it may be asked to
//! do to them, by another program: the words of its manage socket.
//!
//! Olo Rex Client holds the connections to its hosts; what a person
//! does with them (connect one, forward a port, turn on remote access)
//! is in its pane of Preferences, which is another program (Ben,
//! 2026-12-02: "all the host management etc for olo rex client should
//! have moved under preferences too everything should be in there").
//! So the app says how things stand, already in the words a person
//! reads, and Preferences draws that: as Deskbar draws what an app says
//! of itself. An agent reads and asks the same way.
//!
//! **The socket** ([`socket_path`]): a Unix socket of the account's own
//! in its runtime folder, `olo-rex-manage.sock`, there while Olo Rex
//! Client runs. A line of JSON each way.
//!
//! **What a client says** ([`Ask`]):
//!
//! ```json
//! {"show":["hosts","ports"]}
//! {"do":{"id":7,"what":{"connect":{"host":"3f2a…"}}}}
//! ```
//!
//! `show` names the pages this connection is of from now on: each is
//! answered at once as it stands, and again whenever it stands
//! otherwise. Nothing is said while nothing changes, and a page nobody
//! shows is not worked out. `do` asks for one thing ([`Do`]); its `id`
//! is the client's own, to know the answer by.
//!
//! **What the app says** ([`Tell`]): `hello` first (its protocol's
//! number: [`PROTOCOL`]); a page (`hosts`, `ports`, `access`,
//! `diagnostics`) whenever one shown changed; `done` when what was
//! asked was taken up, and `failed` (at once, or later, for what only
//! the host can refuse) with a title and what went wrong, in the app's
//! own words; `said`, a word of how it went ("Copied").
//!
//! The pages are what the app's own windows drew from: rows with their
//! words and their lights, not the hub's records. What is in a row is
//! for a person to read; what an agent acts on are the keys in it
//! (`key`, `kind`).
//!
//! **Two pages are of one host at a time**, and are the app's own
//! records as they are (protocol 2): `host`, everything of Olo's on a
//! far host (its Rex server, Olo's integration, its files kept in step,
//! its screens, the machine's settings), and `server`, a host's Rex
//! server looked after as root. Which host each is of is asked
//! ([`Do::ShowHost`], [`Do::ShowServer`]); the page is `null` while it
//! is of none. They are drawn in Preferences by the crate both programs
//! build with (`olo-rex-panels`, whose `records` documents every field:
//! `HostPage`, `Managed`), and what their buttons ask is that crate's
//! too ([`Do::Host`]: a `HostDo`; [`Do::Server`]: a `ServerAsk`), as it
//! is written:
//!
//! ```json
//! {"do":{"id":3,"what":{"show_host":{"host":"3f2a…","tab":"screens"}}}}
//! {"do":{"id":4,"what":{"host":"check"}}}
//! {"do":{"id":5,"what":{"host":{"change":["skill","install"]}}}}
//! ```
//!
//! A host's page is the app's for as long as some connection shows it:
//! when the last one stops (it shows other pages, or ends), the app lets
//! go of the host, and of root's connection to it.
//!
//! **Five more are the app's other windows of a host** (protocol 3),
//! each the app's record as it is, `null` while it is of nothing, drawn
//! in Preferences by `olo-rex-panels` and asked by its words:
//!
//! - `account`: a far host's account made ready for agents
//!   (`{"shown":…,"stands":…}`: `account::Shown` and the host's
//!   `HostStands`). [`Do::ShowAccount`] says the host; [`Do::Account`]
//!   is an `AccountDo` (`{"run":[{"step":"codex"},"skill"]}`, `"check"`,
//!   `"stop"`).
//! - `carry`: this computer's agent settings against that host's, item
//!   by item (`carry::Shown`: the items and their previews, never the
//!   files). [`Do::ShowCarry`]; [`Do::Carry`] is a `CarryAsk`
//!   (`{"set_choice":{"ids":["…"],"choice":"merge"}}`, `"apply"`).
//! - `repos`: the person's repositories (`{"repos":[…]}`); how each
//!   stands on a host is in that host's `account` page. [`Do::Repos`]
//!   is a `ReposAsk` (`{"set":[…]}`, `"clone"`).
//! - `setup`: a host being added and set up to run Rex (`setup::Setup`).
//!   [`Do::Setup`] is a `SetupAsk` (`{"begin":{"name":"Build",
//!   "address":"ssh://you@build","mode":"shared","set_up":true}}`, then
//!   `{"do":"go"}`, `{"key":1}`).
//! - `move`: an account moved to another host (`moving::Move`).
//!   [`Do::ShowMove`] begins one from a host (or shows the one under
//!   way); [`Do::Move`] is a `MoveDo` (`{"pick":1}`, `"choose"`,
//!   `"go"`).
//!
//! ```json
//! {"show":["hosts","account"]}
//! {"do":{"id":6,"what":{"show_account":{"host":"3f2a…"}}}}
//! {"do":{"id":7,"what":{"account":"check"}}}
//! ```

use std::{
    io::{BufRead as _, BufReader, Write as _},
    os::unix::net::UnixStream,
    path::PathBuf,
};

use serde::{Deserialize, Serialize};

/// The protocol's number, said in `hello`. Counted up when a client
/// built for the one before could no longer make sense of a page, or
/// an app of the one before of what a client asks: 2 has the `host` and
/// `server` pages (an app of 1 takes a `show` that names them for words
/// it doesn't know, and says nothing: a client asks an app of 1 for the
/// first four pages only); 3 has `account`, `carry`, `repos`, `setup`
/// and `move`, the app's other windows of a host (an app of 2 is asked
/// for none of them); 4 adds `backup_restore` for restoring files from a
/// host's cloud backups directly on the host.
pub const PROTOCOL: u32 = 4;

/// Where the socket is: `OLO_REX_MANAGE_SOCK` where that is set (a test
/// desktop's own), else `olo-rex-manage.sock` in the runtime folder.
pub fn socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("OLO_REX_MANAGE_SOCK").filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|p| !p.is_empty()).map_or_else(|| PathBuf::from("/var/tmp"), PathBuf::from);
    runtime.join("olo-rex-manage.sock")
}

/// A page of what the app says.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Page {
    /// The hosts, and how each one's connection stands.
    Hosts,
    /// The ports forwarded here, and those programs in the panes listen on.
    Ports,
    /// Remote access to this computer's own server.
    Access,
    /// What the app and its own server are.
    Diagnostics,
    /// Everything of Olo's on one far host ([`Do::ShowHost`] says which).
    Host,
    /// One host's Rex server, looked after as root ([`Do::ShowServer`]).
    Server,
    /// One host's account, made ready for agents ([`Do::ShowAccount`]).
    Account,
    /// This computer's agent settings against one host's
    /// ([`Do::ShowCarry`]).
    Carry,
    /// The person's repositories.
    Repos,
    /// A host being added and set up ([`Do::Setup`]).
    Setup,
    /// An account being moved to another host ([`Do::ShowMove`]).
    Move,
    /// Restoring files from a far host's cloud backups ([`Do::ShowBackupRestore`]).
    BackupRestore,
}

impl Page {
    /// The protocol an app must speak to know this page's name.
    pub fn since(self) -> u32 {
        match self {
            Page::Hosts | Page::Ports | Page::Access | Page::Diagnostics => 1,
            Page::Host | Page::Server => 2,
            Page::Account | Page::Carry | Page::Repos | Page::Setup | Page::Move => 3,
            Page::BackupRestore => 4,
        }
    }
}

/// What a client says.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    /// The pages this connection is of, from now.
    Show(Vec<Page>),
    /// One thing asked; `id` is the client's own.
    Do { id: u64, what: Do },
}

/// What the app says.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Tell {
    Hello {
        protocol: u32,
        version: String,
    },
    Hosts(Hosts),
    Ports(Ports),
    Access(Access),
    Diagnostics(Diagnostics),
    /// The `host` page: `olo-rex-panels`' `HostPage`, or null while it
    /// is of no host (none asked for, or the host is gone).
    Host(serde_json::Value),
    /// The `server` page: `olo-rex-panels`' `Managed`, or null.
    Server(serde_json::Value),
    /// The `account` page: `{"shown": account::Shown, "stands":
    /// HostStands}` of `olo-rex-panels`, or null.
    Account(serde_json::Value),
    /// The `carry` page: `olo-rex-panels`' `carry::Shown`, or null.
    Carry(serde_json::Value),
    /// The `repos` page: `{"repos": [Repo]}`.
    Repos(serde_json::Value),
    /// The `setup` page: `olo-rex-panels`' `setup::Setup`, or null while
    /// no host is being set up.
    Setup(serde_json::Value),
    /// The `move` page: `olo-rex-panels`' `moving::Move`, or null.
    Move(serde_json::Value),
    /// The `backup_restore` page: `olo-rex-panels`' `HostBackupRestorePage`, or null.
    BackupRestore(serde_json::Value),
    /// What was asked was taken up.
    Done {
        id: u64,
    },
    /// It wasn't done: `title` in a few words, `why` where there is more.
    Failed {
        id: u64,
        title: String,
        why: Option<String>,
    },
    /// A word of how it went.
    Said {
        id: u64,
        text: String,
    },
}

impl Tell {
    /// The page this is, where it is one.
    pub fn page(&self) -> Option<Page> {
        match self {
            Tell::Hosts(_) => Some(Page::Hosts),
            Tell::Ports(_) => Some(Page::Ports),
            Tell::Access(_) => Some(Page::Access),
            Tell::Diagnostics(_) => Some(Page::Diagnostics),
            Tell::Host(_) => Some(Page::Host),
            Tell::Server(_) => Some(Page::Server),
            Tell::Account(_) => Some(Page::Account),
            Tell::Carry(_) => Some(Page::Carry),
            Tell::Repos(_) => Some(Page::Repos),
            Tell::Setup(_) => Some(Page::Setup),
            Tell::Move(_) => Some(Page::Move),
            Tell::BackupRestore(_) => Some(Page::BackupRestore),
            _ => None,
        }
    }
}

/// How something stands, as a light: on, on its way, gone wrong, off.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum Light {
    On,
    Waiting,
    Down,
    #[default]
    Off,
}

/// The hosts, in the app's order (this computer's own server first).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Hosts {
    pub rows: Vec<HostRow>,
}

/// A host: its name and address, how its connection stands (its light,
/// and the same in words), and what can be done to it now.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct HostRow {
    /// Older clients report counts only in the translated status line.
    /// A disconnected host has no current session count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwards: Option<usize>,
    /// What the app knows it by: `local` for this computer's own
    /// server, else the host's id in the settings (`RexHost::id`).
    pub key: String,
    pub name: String,
    /// Its address; "Local" for this computer's own server; empty where
    /// its name *is* its address (a host given no name), not said twice.
    pub address: String,
    pub light: Light,
    /// How it stands, in a word or two ("Connected", "Failed").
    pub state: String,
    /// What went wrong, where something did, whole.
    pub trouble: Option<String>,
    pub local: bool,
    /// Whether Connect has something to do: it isn't connected, nor on
    /// its way.
    pub connects: bool,
    /// Whether the same button is Disconnect: for a host connected, or
    /// on its way.
    pub disconnects: bool,
    /// Whether what is on it can be looked after from here (Manage
    /// Host…): any host but this computer's own server.
    pub far: bool,
    /// Whether its Rex server can be looked after from here (Manage Rex
    /// Server…): a host reached over SSH as an account.
    pub managed: bool,
    /// What it means for its sessions and its ports, in a sentence or
    /// two; empty where its trouble says it.
    pub line: String,
}

/// The ports: those forwarded here first (the person's own doing), then
/// those programs in the panes listen on.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Ports {
    pub rows: Vec<PortRow>,
    /// The hosts a port can be forwarded from now (another host than
    /// this computer, with a session to forward through): key and name.
    pub from: Vec<(String, String)>,
}

/// What a row of the ports is of.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PortKind {
    /// A port a program in a pane listens on: its host, a session of it
    /// to forward through, and whether it is this computer's (then it
    /// is here already).
    Listening { host_key: String, session_id: String, port: u16, here: bool },
    /// A port forwarded here: the forward, the port here, and whether
    /// it failed to come back (then it is removed, not stopped).
    Forwarded { id: String, local_port: u16, failed: bool },
}

/// A port, the program on it, its host, who made it, whether it is
/// kept, and how it stands.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PortRow {
    pub kind: PortKind,
    /// The port, where it is.
    pub port: String,
    /// The port it is on this computer, which Open opens; empty for
    /// another host's that isn't forwarded.
    pub here: String,
    pub program: String,
    pub host: String,
    /// Who made a forward ("You", "Link", "Agent"); empty for a port
    /// only listened on.
    pub made: String,
    /// Whether the app brings this forward back by itself.
    pub kept: bool,
    pub light: Light,
    /// How it stands, in a word.
    pub state: String,
    /// What that means, in a sentence.
    pub line: String,
    /// Why a forward couldn't be brought back, where one couldn't.
    pub trouble: Option<String>,
}

/// Where reaching this computer's server from elsewhere stands.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// Tailscale off, starting, or the server not connected: nothing to
    /// scan yet.
    #[default]
    Off,
    /// The server is to be signed in to Tailscale: its page, once the
    /// server has given the link.
    SignIn(Option<String>),
    /// On the tailnet: the address a device pairs with.
    Pair(String),
}

impl Step {
    /// What the code to scan says, if there is one to show.
    pub fn code(&self) -> Option<&str> {
        match self {
            Step::SignIn(link) => link.as_deref(),
            Step::Pair(url) => Some(url),
            Step::Off => None,
        }
    }
}

/// Remote access: this computer's server over Tailscale.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct Access {
    /// Whether it can be turned on or off now (the server is connected
    /// and has said how Tailscale stands).
    pub known: bool,
    /// Whether it is on (or on its way on or off).
    pub on: bool,
    pub light: Light,
    /// How it stands, in a sentence.
    pub stands: String,
    pub step: Step,
}

/// What is asked of Tailscale on this computer's server.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Tailscale {
    Enable,
    Disable,
    /// A sign-in link asked of the server.
    Login,
    /// The sign-in page opened here.
    OpenLink(String),
}

/// What the app and this computer's own server are: a label and what it
/// says, a row each, and the two texts that are copied whole.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct Diagnostics {
    pub rows: Vec<(String, String)>,
    pub version_info: String,
    pub debug_info: String,
}

/// A window of a host, asked for by its name. (They were the app's own
/// windows: `host` and `server` until protocol 2, the rest until 3.
/// Asked for by these words, the app shows each where it is now, in
/// Preferences, which draws it from its page.)
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Window {
    /// Add Host…: a host's address and a name, and its setting up.
    AddHost,
    /// Manage Host…: what of Olo's is on `host` (its page in
    /// Preferences).
    Host,
    /// Manage Rex Server…: `host`'s own Rex server, as root (its window
    /// in Preferences).
    Server,
    /// Set Up This Host's Account….
    Account,
    /// Move to Another Host….
    Move,
}

/// One thing asked of the app.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Do {
    Connect {
        host: String,
    },
    Disconnect {
        host: String,
    },
    /// A port of `host` forwarded here (to the same port here, or
    /// another where that is taken); `keep`: brought back by itself.
    Forward {
        host: String,
        port: u16,
        keep: bool,
    },
    /// Whether the forward `id` is brought back by itself.
    KeepForward {
        id: String,
        keep: bool,
    },
    /// The forward `id` stopped (or, one that failed, removed).
    StopForward {
        id: String,
    },
    /// What a port's Open does: this computer's own, or one forwarded
    /// here, opened in the browser; another host's, forwarded first.
    OpenPort(PortKind),
    Tailscale(Tailscale),
    /// A window of the app's own opened, of `host` where it is of one.
    Open {
        window: Window,
        host: Option<String>,
    },
    /// `host`'s Rex server told to read its configuration again.
    ReloadServer {
        host: String,
    },
    /// The host the `host` page is of from now, and the tab of it shown
    /// where one is named ("rex", "olo", "files", "screens", "tweaks");
    /// no host: the page is let go of.
    ShowHost {
        host: Option<String>,
        tab: Option<String>,
    },
    /// What a button of the `host` page asks: a `HostDo` of
    /// `olo-rex-panels`, as it is written.
    Host(serde_json::Value),
    /// The host whose Rex server the `server` page is of from now
    /// (`update`: gone straight to the question of updating it, once it
    /// has been looked at); no host: let go of, and root's connection
    /// with it.
    ShowServer {
        host: Option<String>,
        update: bool,
    },
    /// What the `server` page asks: a `ServerAsk` of `olo-rex-panels`.
    Server(serde_json::Value),
    /// The host whose account the `account` page is of from now; no
    /// host: let go of (what is being done there goes on to its end).
    ShowAccount {
        host: Option<String>,
    },
    /// What the `account` page asks: an `AccountDo` of `olo-rex-panels`.
    Account(serde_json::Value),
    /// The host whose agent settings the `carry` page compares from
    /// now; no host: let go of.
    ShowCarry {
        host: Option<String>,
    },
    /// What the `carry` page asks: a `CarryAsk` of `olo-rex-panels`.
    Carry(serde_json::Value),
    /// What the `repos` page asks: a `ReposAsk` of `olo-rex-panels`.
    Repos(serde_json::Value),
    /// What the `setup` page asks: a `SetupAsk` of `olo-rex-panels`.
    Setup(serde_json::Value),
    /// A move begun from `host`, where none is under way (the `move`
    /// page says where it stands); no host: a move not yet agreed to is
    /// given up, one under way goes on.
    ShowMove {
        host: Option<String>,
    },
    /// What the `move` page asks: a `MoveDo` of `olo-rex-panels`.
    Move(serde_json::Value),
    /// The host whose backup restore window is shown; none: let go of.
    ShowBackupRestore {
        host: Option<String>,
    },
    /// What the `backup_restore` window asks: a `BackupRestoreDo` of `olo-rex-panels`.
    BackupRestore(serde_json::Value),
}

/// A connection to the app, as a client has it: what it says is read by
/// a thread of its own, which calls `heard` for each word and `gone`
/// once when the app has gone (or was never there).
pub struct Client {
    stream: UnixStream,
}

impl Client {
    /// Connects, and reads from then on: `heard` for each word the app
    /// says, on the reading thread; `gone` when the connection ends.
    /// None where no Olo Rex Client is there to answer.
    pub fn connect(heard: impl Fn(Tell) + Send + 'static, gone: impl FnOnce() + Send + 'static) -> Option<Client> {
        Self::connect_at(&socket_path(), heard, gone)
    }

    /// [`Client::connect`], to the socket at `path`.
    pub fn connect_at(path: &std::path::Path, heard: impl Fn(Tell) + Send + 'static, gone: impl FnOnce() + Send + 'static) -> Option<Client> {
        let stream = UnixStream::connect(path).ok()?;
        let reading = stream.try_clone().ok()?;
        std::thread::Builder::new()
            .name("rex-manage".into())
            .spawn(move || {
                for line in BufReader::new(reading).lines() {
                    let Ok(line) = line else { break };
                    // (A word of a later protocol's: not ours to act on.)
                    if let Ok(tell) = serde_json::from_str::<Tell>(&line) {
                        heard(tell);
                    }
                }
                gone();
            })
            .ok()?;
        Some(Client { stream })
    }

    /// Says `ask`. False where the app has gone.
    pub fn say(&self, ask: &Ask) -> bool {
        let Ok(mut line) = serde_json::to_string(ask) else { return false };
        line.push('\n');
        (&self.stream).write_all(line.as_bytes()).is_ok()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // (The reading thread ends with it.)
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words on the wire are the ones the documentation gives: what
    /// an agent writes by hand is taken, and what a page says is read
    /// back as it was said. (A rename of a variant would break every
    /// client built before it, silently: its page would be dropped as a
    /// word not understood.)
    #[test]
    fn the_words_are_the_documented_ones() {
        assert_eq!(serde_json::from_str::<Ask>(r#"{"show":["hosts","ports","access","diagnostics"]}"#).unwrap(), Ask::Show(vec![Page::Hosts, Page::Ports, Page::Access, Page::Diagnostics]));
        assert_eq!(serde_json::from_str::<Ask>(r#"{"do":{"id":7,"what":{"connect":{"host":"3f2a"}}}}"#).unwrap(), Ask::Do { id: 7, what: Do::Connect { host: "3f2a".into() } });
        assert_eq!(
            serde_json::from_str::<Ask>(r#"{"do":{"id":8,"what":{"open_port":{"forwarded":{"id":"f1","local_port":8080,"failed":false}}}}}"#).unwrap(),
            Ask::Do { id: 8, what: Do::OpenPort(PortKind::Forwarded { id: "f1".into(), local_port: 8080, failed: false }) }
        );
        assert_eq!(serde_json::from_str::<Ask>(r#"{"do":{"id":9,"what":{"tailscale":"enable"}}}"#).unwrap(), Ask::Do { id: 9, what: Do::Tailscale(Tailscale::Enable) });
        let hosts = Tell::Hosts(Hosts { rows: vec![HostRow { key: "local".into(), name: "This computer".into(), light: Light::On, state: "Connected".into(), local: true, ..HostRow::default() }] });
        let said = serde_json::to_string(&hosts).unwrap();
        assert!(said.starts_with(r#"{"hosts":{"rows":[{"key":"local","#), "{said}");
        assert!(said.contains(r#""light":"on""#), "{said}");
        assert_eq!(serde_json::from_str::<Tell>(&said).unwrap(), hosts);
        assert_eq!(serde_json::to_string(&Tell::Failed { id: 7, title: "Couldn’t connect".into(), why: None }).unwrap(), r#"{"failed":{"id":7,"title":"Couldn’t connect","why":null}}"#);
        // A host's own page, asked for by its key and its tab's name; what
        // a button of it asks goes as the drawing crate writes it.
        assert_eq!(serde_json::from_str::<Ask>(r#"{"show":["hosts","host","server"]}"#).unwrap(), Ask::Show(vec![Page::Hosts, Page::Host, Page::Server]));
        assert_eq!(
            serde_json::from_str::<Ask>(r#"{"do":{"id":3,"what":{"show_host":{"host":"3f2a","tab":"screens"}}}}"#).unwrap(),
            Ask::Do { id: 3, what: Do::ShowHost { host: Some("3f2a".into()), tab: Some("screens".into()) } }
        );
        assert_eq!(serde_json::from_str::<Ask>(r#"{"do":{"id":4,"what":{"host":"check"}}}"#).unwrap(), Ask::Do { id: 4, what: Do::Host(serde_json::json!("check")) });
        assert_eq!(serde_json::to_string(&Tell::Host(serde_json::Value::Null)).unwrap(), r#"{"host":null}"#);
        // The app's other windows of a host, as documented.
        assert_eq!(serde_json::from_str::<Ask>(r#"{"show":["account","carry","repos","setup","move"]}"#).unwrap(), Ask::Show(vec![Page::Account, Page::Carry, Page::Repos, Page::Setup, Page::Move]));
        assert_eq!(serde_json::from_str::<Ask>(r#"{"do":{"id":6,"what":{"show_account":{"host":"3f2a"}}}}"#).unwrap(), Ask::Do { id: 6, what: Do::ShowAccount { host: Some("3f2a".into()) } });
        assert_eq!(serde_json::from_str::<Ask>(r#"{"do":{"id":7,"what":{"account":"check"}}}"#).unwrap(), Ask::Do { id: 7, what: Do::Account(serde_json::json!("check")) });
        assert_eq!(serde_json::from_str::<Ask>(r#"{"do":{"id":8,"what":{"move":{"pick":1}}}}"#).unwrap(), Ask::Do { id: 8, what: Do::Move(serde_json::json!({"pick": 1})) });
        assert_eq!(serde_json::to_string(&Tell::Setup(serde_json::Value::Null)).unwrap(), r#"{"setup":null}"#);
    }
}
