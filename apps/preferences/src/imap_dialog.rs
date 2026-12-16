//! Account details come first. Continue looks up servers by domain.
//! Server Settings opens the same review page without a lookup.
//! Back keeps the edited endpoints for the same address.
//!
//! Continue finds the address's servers (`olo_mail::discover`, on a
//! worker, each step told and Stop heard); it needs the address alone,
//! and nothing is signed in to then. Add Account signs in to both
//! servers (`olo_mail::servers::try_servers`, nothing sent), and only
//! then is the password kept in the login keyring and the account in
//! Mail's list, which the tab follows. A saved password goes only to the
//! servers and user names it was saved for: change any of them, or the
//! address, and it's typed again. A certificate the system doesn't vouch
//! for is asked about in an alert over the dialog, its fingerprint
//! shown, Cancel its default button, and trusted for that one server and
//! port only.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use olo_kit::{
    Child, ClickEvent, Cx, Element, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, SharedString, Styled as _, View, WindowHandle, WindowOptions, canvas, div, metrics as m,
    px, style, theme,
    widgets::{Button, MenuField, StringView, TextControl, TextField, TextFieldEvent, button_width, divider_for, separator, text_field},
    words,
};
use olo_mail::{
    Endpoint, ImapAccount, Security, SentCopy, Servers, SmtpEndpoint, Trouble,
    cert::Untrusted,
    discover::{self, Found, Source, Step},
    servers::{self, Refused},
};
use olo_sync::Mutex;

/// How wide the dialog is: the two servers side by side.
pub const WIDTH: f32 = 546.0;

/// One dialog at a time.
static OPEN: Mutex<Option<WindowHandle<ImapDialog>>> = Mutex::new(None);

/// The dialog opened, for a new account (None) or to change the one of
/// that id; raised where it's open already.
pub fn open(editing: Option<String>) {
    let mut slot = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(w) = slot.as_ref().filter(|w| w.is_open()) {
        olo_kit::raise(Some(w));
        return;
    }
    let options = options(editing.is_some());
    *slot = Some(olo_kit::open_window(options, move |cx| ImapDialog::new(editing, cx)));
}

/// The account and server pages share a window that fits the current step.
pub(crate) fn options(editing: bool) -> WindowOptions {
    let title = if editing { "Edit IMAP Account" } else { "Add an IMAP Account" };
    WindowOptions { fixed: true, ..WindowOptions::new(words::tr(title), WIDTH, 120.0).dialog() }
}

/// The states the layout lint draws the dialog in.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MadeUp {
    Start,
    Looking,
    Found,
    WrongPort,
    Elsewhere,
    Trying,
    Editing,
}

#[cfg(test)]
impl MadeUp {
    pub(crate) const ALL: [MadeUp; 7] = [MadeUp::Start, MadeUp::Looking, MadeUp::Found, MadeUp::WrongPort, MadeUp::Elsewhere, MadeUp::Trying, MadeUp::Editing];
}

/// One of the two servers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Which {
    Incoming,
    Outgoing,
}

/// One of a server's fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Host,
    Port,
    User,
}

/// Which field a problem is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Address,
    Password,
    Server(Which, Part),
}

/// A server's three fields: its name, its port, and the user name it
/// takes.
struct ServerFields {
    host: Child<TextField>,
    port: Child<TextField>,
    user: Child<TextField>,
}

impl ServerFields {
    fn of(&self, part: Part) -> &Child<TextField> {
        match part {
            Part::Host => &self.host,
            Part::Port => &self.port,
            Part::User => &self.user,
        }
    }

    fn all(&self) -> [&Child<TextField>; 3] {
        [&self.host, &self.port, &self.user]
    }
}

/// A certificate the person trusted, for the server, port and security
/// that showed it: it goes with that endpoint, and with no other typed
/// or chosen since.
#[derive(Clone, Debug, PartialEq)]
struct Pin {
    host: String,
    port: u16,
    security: Security,
    sha256: String,
}

impl Pin {
    /// The fingerprint, where the endpoint is still the one it was
    /// trusted for.
    fn for_endpoint(pin: &Option<Pin>, host: &str, port: u16, security: Security) -> Option<String> {
        pin.as_ref().filter(|p| p.host.eq_ignore_ascii_case(host) && p.port == port && p.security == security).map(|p| p.sha256.clone())
    }
}

/// The password a sign-in uses.
enum Pass {
    /// Typed now.
    Typed(String),
    /// The one kept under this name for the account's saved version, sent to the very servers
    /// and user names it was kept for.
    Kept(String),
}

/// Why there's no password to sign in with.
enum NoPass {
    /// None typed, and none kept.
    Missing,
    /// One kept, but the servers, user names or address changed since.
    Again,
}

/// The security a server menu offers, in its order: IMAP's (TLS, or
/// none for a server on this computer) and SMTP's.
const IMAP_SECURITY: [Security; 2] = [Security::Tls, Security::Plain];
const SMTP_SECURITY: [Security; 3] = [Security::Tls, Security::StartTls, Security::Plain];

/// A security choice in words.
fn security_said(s: Security) -> &'static str {
    match s {
        Security::Tls => "TLS",
        Security::StartTls => "STARTTLS",
        Security::Plain => "None, this computer only",
    }
}

/// Where the dialog is.
#[derive(Clone, Debug, PartialEq)]
enum Stage {
    /// The account typed; Continue finds its servers.
    Start,
    /// Back from the servers. Keep both endpoints until the address changes.
    Account,
    /// Finding them.
    Looking,
    /// The servers there to check (found, typed or the account's own);
    /// Add Account (Save) signs in.
    Ready,
    /// Signing in to both: Stop goes back to Ready.
    Trying,
    /// Both took it: the password and the account being kept.
    Saving,
    /// The address is set up elsewhere: its Integrations tab.
    Elsewhere(String),
}

impl Stage {
    /// Waiting on a worker: every field and the default button off.
    fn busy(&self) -> bool {
        matches!(self, Stage::Looking | Stage::Trying | Stage::Saving)
    }
}

/// What the status block says: a line, and below it why or what next.
#[derive(Clone, Debug, Default, PartialEq)]
struct Status {
    main: String,
    sub: String,
    /// A problem: the first line in error red.
    wrong: bool,
}

impl Status {
    fn said(main: impl Into<String>, sub: impl Into<String>) -> Status {
        Status { main: main.into(), sub: sub.into(), wrong: false }
    }

    /// Before anything's done.
    fn start() -> Status {
        Status::said(words::tr("Olo checks only the domain for server settings."), words::tr("Olo contacts the mail servers when you choose Add Account."))
    }

    /// Finding the servers, at `step`.
    fn looking(step: &str) -> Status {
        Status::said(step, words::tr("Nothing is sent to them yet."))
    }

    /// Servers found: where, and what to do next.
    fn found(from: &Source, provider: Option<&str>, app_passwords: bool) -> Status {
        let sub = match provider {
            Some(p) if app_passwords => olo_kit::tr!("{} needs an app password for Olo. Make an App Password opens the page where you create one.", p),
            _ => words::tr("Check them, then add the account. Nothing has been sent to them yet.").into(),
        };
        Status::said(source(from), sub)
    }

    /// Servers found at another domain than the address's: said before
    /// anything is sent to them.
    fn foreign(host: &str) -> Status {
        Status {
            main: olo_kit::tr!("These servers are at {}, not at your address’s domain.", host),
            sub: words::tr("Add the account only if this is your mail provider. Nothing has been sent to them yet.").into(),
            wrong: true,
        }
    }

    /// Signing in to both, starting with `host`.
    fn trying(host: &str) -> Status {
        Status::said(olo_kit::tr!("Signing in to {}…", host), words::tr("Olo signs in to both servers and signs out again. No mail is sent."))
    }

    /// An account kept, opened to change.
    fn editing() -> Status {
        Status::said(words::tr("Change what you need, then save."), words::tr("Olo signs in to both servers again before it keeps the change."))
    }

    /// An address set up on another tab.
    fn elsewhere(provider: &str, tab: &str) -> Status {
        Status::said(olo_kit::tr!("{} accounts are set up on the {} tab.", provider, tab), words::tr("That tab connects the account to Mail and Calendar with its own sign-in."))
    }
}

/// A step of finding the servers, in words.
fn step_said(step: &Step) -> String {
    match step {
        Step::Asking(d) => olo_kit::tr!("Asking {} for its mail settings…", d),
        Step::MailServers(d) => olo_kit::tr!("Looking up {}’s mail servers…", d),
        Step::Guessing(d) => olo_kit::tr!("Trying the usual server names at {}…", d),
    }
}

pub enum DialogMsg {
    /// A step of the search of that number: one stopped since is let go of.
    Step(u64, Step),
    Found(u64, Found),
    /// Both servers tried, for the try of that number (None: no
    /// password, typed or kept). One stopped since is let go of.
    Tried(u64, Option<Result<usize, Refused>>),
    /// The account and its password kept, or why not.
    Kept(Result<(), servers::Saving>),
    /// The certificate a server showed at the try of that number, at the
    /// security it was tried with, asked about: trusted, or not.
    Trust(u64, Which, Security, Untrusted, bool),
}

pub struct ImapDialog {
    name: Child<TextField>,
    address: Child<TextField>,
    password: Child<TextField>,
    incoming: ServerFields,
    outgoing: ServerFields,
    /// How each server is spoken to.
    imap_security: Security,
    security: Security,
    stage: Stage,
    status: Status,
    /// What the status block said before a problem took it.
    before: Status,
    wrong: Option<Field>,
    /// The account changed (its id), where it's one kept.
    editing: Option<String>,
    /// That account as it was kept: its saved password goes only to
    /// these servers and user names.
    kept: Option<ImapAccount>,
    /// Who keeps a copy of what's sent, and the certificates trusted for
    /// each server, as found, kept or trusted here.
    sent_copy: SentCopy,
    pins: (Option<Pin>, Option<Pin>),
    /// Where its provider makes app passwords.
    app_passwords: Option<String>,
    /// The search under way's stop, and its number: Stop moves it on, so
    /// what one stopped finds is let go of when it comes.
    stop: Arc<AtomicBool>,
    look: u64,
    /// The try at signing in under way's stop, and its number, as for
    /// the search: Stop begins no step after the one under way.
    trying: Arc<AtomicBool>,
    attempt: u64,
    /// The servers of the try waited on or last refused.
    tried: Option<Servers>,
}

impl Drop for ImapDialog {
    /// The window closed however it was (its close box too): what it set
    /// going is stopped at its next step.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.trying.store(true, Ordering::SeqCst);
    }
}

/// The fields' labels, for where their text begins.
const LABELS: [&str; 4] = ["Name:", "Address:", "Password:", "User name:"];

impl ImapDialog {
    fn new(editing: Option<String>, cx: &mut Cx<Self>) -> ImapDialog {
        // (Literals, so the hints are said in the person's language.)
        let field = |cx: &mut Cx<Self>, name: &'static str, hint: &'static str, password: bool| {
            // (The servers' columns are narrow: a long host or user name
            // ends in an ellipsis while its field is idle.)
            let narrow = name.ends_with("server") || name.ends_with("user name");
            let f = text_field(cx, |f| {
                let f = f.name(name).hint(hint).password(password);
                if narrow { f.may_shorten() } else { f }
            });
            cx.subscribe(&f, move |v: &mut ImapDialog, e: &TextFieldEvent, cx| match e {
                TextFieldEvent::Entered => v.go(cx),
                TextFieldEvent::Changed => {
                    // (What was wrong is put right as it's typed over:
                    // what the block said before it comes back.)
                    if v.status.wrong && !v.stage.busy() {
                        v.status = std::mem::take(&mut v.before);
                        v.wrong = None;
                    }
                    // (Another address may be set up here after all.)
                    if matches!(v.stage, Stage::Elsewhere(_)) {
                        v.stage = Stage::Start;
                        v.status = Status::start();
                        v.enable(cx);
                    }
                    // (Another address: what was found or trusted for
                    // the last one goes, and a new account looks again.)
                    if name == "Address" && !v.stage.busy() {
                        v.pins = (None, None);
                        v.app_passwords = None;
                        if matches!(v.stage, Stage::Ready | Stage::Account) && v.editing.is_none() {
                            v.stage = Stage::Start;
                            v.status = Status::start();
                            v.enable(cx);
                        }
                    }
                    cx.invalidate();
                }
                _ => {}
            });
            f
        };
        let name = field(cx, "Name", "mailbox.org", false);
        let address = field(cx, "Address", "you@example.org", false);
        let password = field(cx, "Password", "the account’s password or an app password", true);
        let incoming = ServerFields { host: field(cx, "Incoming server", "", false), port: field(cx, "Incoming port", "", false), user: field(cx, "Incoming user name", "", false) };
        let outgoing = ServerFields { host: field(cx, "Outgoing server", "", false), port: field(cx, "Outgoing port", "", false), user: field(cx, "Outgoing user name", "", false) };
        let mut d = ImapDialog {
            name,
            address,
            password,
            incoming,
            outgoing,
            imap_security: Security::Tls,
            security: Security::Tls,
            stage: Stage::Start,
            status: Status::start(),
            before: Status::default(),
            wrong: None,
            editing: None,
            kept: None,
            sent_copy: SentCopy::Detect,
            pins: (None, None),
            app_passwords: None,
            stop: Arc::new(AtomicBool::new(false)),
            look: 0,
            trying: Arc::new(AtomicBool::new(false)),
            attempt: 0,
            tried: None,
        };
        let kept = editing.as_ref().and_then(|id| servers::imap_accounts().into_iter().find(|a| a.account().is(id)));
        match kept {
            Some(a) => {
                d.editing = editing;
                d.name.update(cx, |f, cx| f.set_text(a.name.clone(), cx));
                d.address.update(cx, |f, cx| f.set_text(a.address.clone(), cx));
                d.password.update(cx, |f, cx| f.set_hint(words::tr("unchanged: the one in the keyring"), cx));
                d.fill(&a.servers, cx);
                d.kept = Some(a);
                d.stage = Stage::Account;
                d.status = Status::editing();
                d.name.focus(cx);
            }
            None => d.address.focus(cx),
        }
        d.enable(cx);
        d
    }

    /// The dialog in one of [`MadeUp`]'s states, with no network and
    /// no keyring.
    #[cfg(test)]
    pub(crate) fn made_up(state: MadeUp, cx: &mut Cx<Self>) -> Self {
        let mut d = ImapDialog::new(None, cx);
        let address = "ada.lovelace@analytical-engine.example";
        d.address.update(cx, |f, cx| f.set_text(address, cx));
        let found = Servers {
            imap: Endpoint { host: "imap.analytical-engine.example".into(), port: servers::IMAPS, security: Security::Tls, pinned: None },
            smtp: SmtpEndpoint { host: "smtp.analytical-engine.example".into(), port: servers::SUBMISSION, security: Security::StartTls, pinned: None },
            username: address.into(),
            smtp_username: None,
            sent_copy: SentCopy::Detect,
        };
        match state {
            MadeUp::Start => {}
            MadeUp::Looking => {
                d.stage = Stage::Looking;
                d.status = Status::looking(&step_said(&Step::Asking("autoconfig.analytical-engine.example".into())));
            }
            MadeUp::Found | MadeUp::WrongPort | MadeUp::Trying | MadeUp::Editing => {
                d.fill(&found, cx);
                d.name.update(cx, |f, cx| f.set_text("Analytical Engine", cx));
                d.stage = Stage::Ready;
                d.app_passwords = Some("https://example.org/app-passwords".into());
                d.status = Status::found(&Source::MailServers("analytical-engine.example".into(), "mailbox.org".into()), Some("mailbox.org"), true);
                match state {
                    // (As Add Account finds it: `typed` says the problem.)
                    MadeUp::WrongPort => {
                        d.incoming.port.update(cx, |f, cx| f.set_text("143", cx));
                        let _ = d.typed(cx);
                    }
                    MadeUp::Trying => {
                        d.stage = Stage::Trying;
                        d.status = Status::trying(&found.imap.host);
                    }
                    MadeUp::Editing => {
                        d.editing = Some("imap:ada.lovelace@analytical-engine.example".into());
                        d.status = Status::editing();
                    }
                    _ => {}
                }
            }
            MadeUp::Elsewhere => {
                d.address.update(cx, |f, cx| f.set_text("ada@fastmail.example", cx));
                d.stage = Stage::Elsewhere("Fastmail".into());
                d.status = Status::elsewhere("Fastmail", "Fastmail");
            }
        }
        d.enable(cx);
        d
    }

    fn text(&self, f: &Child<TextField>, cx: &Cx<Self>) -> String {
        f.read(cx).text().trim().to_owned()
    }

    /// The server fields filled in from `servers`.
    fn fill(&mut self, servers: &Servers, cx: &mut Cx<Self>) {
        let set = |f: &Child<TextField>, text: String, cx: &mut Cx<Self>| f.update(cx, |f, cx| f.set_text(text, cx));
        set(&self.incoming.host, servers.imap.host.clone(), cx);
        set(&self.incoming.port, servers.imap.port.to_string(), cx);
        set(&self.incoming.user, servers.username.clone(), cx);
        set(&self.outgoing.host, servers.smtp.host.clone(), cx);
        set(&self.outgoing.port, servers.smtp.port.to_string(), cx);
        set(&self.outgoing.user, servers.smtp_user().to_owned(), cx);
        self.imap_security = servers.imap.security;
        self.security = servers.smtp.security;
        self.sent_copy = servers.sent_copy;
        let pin = |host: &str, port: u16, security: Security, sha: &Option<String>| sha.clone().map(|sha256| Pin { host: host.to_owned(), port, security, sha256 });
        self.pins = (pin(&servers.imap.host, servers.imap.port, servers.imap.security, &servers.imap.pinned), pin(&servers.smtp.host, servers.smtp.port, servers.smtp.security, &servers.smtp.pinned));
    }

    /// Each field on or off, as the stage has them.
    fn enable(&self, cx: &mut Cx<Self>) {
        let account = matches!(self.stage, Stage::Start | Stage::Elsewhere(_) | Stage::Account);
        let servers = self.stage == Stage::Ready;
        for f in [&self.name, &self.address, &self.password] {
            f.update(cx, |f, cx| f.set_enabled(account, cx));
        }
        for f in self.incoming.all().into_iter().chain(self.outgoing.all()) {
            f.update(cx, |f, cx| f.set_enabled(servers, cx));
        }
    }

    /// Return, or the default button: whatever it says now.
    fn go(&mut self, cx: &mut Cx<Self>) {
        match self.stage.clone() {
            Stage::Start => self.look(cx),
            Stage::Account => self.show_servers(cx),
            Stage::Ready => self.try_servers(cx),
            Stage::Elsewhere(tab) => {
                olo_kit::app_menu::open_settings(&format!("integrations/{tab}"));
                cx.close_window();
            }
            Stage::Looking | Stage::Trying | Stage::Saving => {}
        }
        self.enable(cx);
        if self.stage == Stage::Account && self.wrong == Some(Field::Password) {
            self.password.focus(cx);
        }
        cx.invalidate();
    }

    fn problem(&mut self, field: Option<Field>, main: impl Into<String>, sub: impl Into<String>) {
        if !self.status.wrong {
            self.before = std::mem::take(&mut self.status);
        }
        self.status = Status { main: main.into(), sub: sub.into(), wrong: true };
        self.wrong = field;
        if self.stage == Stage::Ready && matches!(field, Some(Field::Password | Field::Address)) {
            self.stage = Stage::Account;
        }
    }

    fn show_servers(&mut self, cx: &mut Cx<Self>) {
        if self.stage == Stage::Start {
            let address = self.text(&self.address, cx);
            if !address.rsplit_once('@').is_some_and(|(l, d)| !l.is_empty() && d.contains('.')) {
                self.problem(Some(Field::Address), words::tr("Type the whole address."), words::tr("It looks like name@example.org."));
                cx.invalidate();
                return;
            }
            self.fill(
                &Servers {
                    imap: Endpoint { host: String::new(), port: servers::IMAPS, security: Security::Tls, pinned: None },
                    smtp: SmtpEndpoint { host: String::new(), port: servers::SUBMISSIONS, security: Security::Tls, pinned: None },
                    username: address,
                    smtp_username: None,
                    sent_copy: SentCopy::Detect,
                },
                cx,
            );
        }
        self.stage = Stage::Ready;
        self.enable(cx);
        self.incoming.host.focus(cx);
        cx.invalidate();
    }

    /// Continue: the address's servers looked for, on a worker. The
    /// address alone is needed: the password is asked for when the
    /// account is added.
    fn look(&mut self, cx: &mut Cx<Self>) {
        let address = self.text(&self.address, cx);
        if !address.contains('@') || !address.rsplit_once('@').is_some_and(|(l, d)| !l.is_empty() && d.contains('.')) {
            self.problem(Some(Field::Address), words::tr("Type the whole address."), words::tr("It looks like name@example.org."));
            return;
        }
        self.stage = Stage::Looking;
        self.status = Status::looking(&olo_kit::tr!("Looking for {}’s mail servers…", address));
        self.stop = Arc::new(AtomicBool::new(false));
        self.look += 1;
        self.enable(cx);
        let (stop, send, n) = (self.stop.clone(), cx.messenger(), self.look);
        std::thread::spawn(move || {
            let net = discover::Net::real();
            let found = discover::discover(&address, &net, &stop, &mut |step| {
                send.send(DialogMsg::Step(n, step));
            });
            send.send(DialogMsg::Found(n, found));
        });
    }

    /// Cancel or Escape: whatever is under way stopped and the dialog
    /// closed; not while the account is being kept.
    fn cancel(&mut self, cx: &mut Cx<Self>) {
        if self.stage == Stage::Saving {
            return;
        }
        self.stop.store(true, Ordering::SeqCst);
        self.trying.store(true, Ordering::SeqCst);
        cx.close_window();
    }

    /// Stop while looking: back to the start at once, and whatever the
    /// search finds after let go of.
    fn stop_looking(&mut self, cx: &mut Cx<Self>) {
        if self.stage != Stage::Looking {
            return;
        }
        self.stop.store(true, Ordering::SeqCst);
        self.look += 1;
        self.stage = Stage::Start;
        self.status = Status::start();
        self.enable(cx);
        cx.invalidate();
    }

    /// What's typed, as servers: None, and the problem said, where a field
    /// can't be.
    fn typed(&mut self, cx: &Cx<Self>) -> Option<Servers> {
        let (in_host, out_host) = (self.text(&self.incoming.host, cx), self.text(&self.outgoing.host, cx));
        let port = |f: &Child<TextField>| f.read(cx).text().trim().parse::<u16>().ok().filter(|p| *p > 0);
        let (in_port, out_port) = (port(&self.incoming.port), port(&self.outgoing.port));
        let (in_user, out_user) = (self.text(&self.incoming.user, cx), self.text(&self.outgoing.user, cx));
        let at = Field::Server;
        if in_host.is_empty() {
            self.problem(Some(at(Which::Incoming, Part::Host)), words::tr("Type the incoming server."), words::tr("Your provider’s help pages name it. It often starts with “imap.”"));
            return None;
        }
        let Some(in_port) = in_port else {
            self.problem(Some(at(Which::Incoming, Part::Port)), words::tr("Type the incoming server’s port."), words::tr("IMAP over TLS is on port 993."));
            return None;
        };
        // (Plain text, "None", only to this computer: Proton Bridge.)
        if self.imap_security == Security::Plain && !olo_mail::loopback(&in_host) {
            self.problem(
                Some(at(Which::Incoming, Part::Host)),
                olo_kit::tr!("{} isn’t on this computer.", in_host),
                words::tr("Choose TLS for a server elsewhere. “None” is only for one on this computer."),
            );
            return None;
        }
        // (Proton Bridge takes 143 in plain text, as chosen: a server
        // over TLS there would want STARTTLS.)
        if in_port == 143 && self.imap_security != Security::Plain {
            self.problem(
                Some(at(Which::Incoming, Part::Port)),
                words::tr("Port 143 wants STARTTLS, which Olo doesn’t use for IMAP."),
                words::tr("Use port 993, where servers take IMAP over TLS from the start."),
            );
            return None;
        }
        if out_host.is_empty() {
            self.problem(Some(at(Which::Outgoing, Part::Host)), words::tr("Type the outgoing server."), words::tr("Your provider’s help pages name it. It often starts with “smtp.”"));
            return None;
        }
        let Some(out_port) = out_port else {
            self.problem(Some(at(Which::Outgoing, Part::Port)), words::tr("Type the outgoing server’s port."), words::tr("465 with TLS, or 587 with STARTTLS."));
            return None;
        };
        if self.security == Security::Plain && !olo_mail::loopback(&out_host) {
            self.problem(
                Some(at(Which::Outgoing, Part::Host)),
                olo_kit::tr!("{} isn’t on this computer.", out_host),
                words::tr("Choose TLS or STARTTLS for a server elsewhere. “None” is only for one on this computer."),
            );
            return None;
        }
        if in_user.is_empty() {
            self.problem(Some(at(Which::Incoming, Part::User)), words::tr("Type the user name the incoming server takes."), words::tr("Most take the whole address."));
            return None;
        }
        let username = in_user;
        let out_user = if out_user.is_empty() { username.clone() } else { out_user };
        // (A certificate trusted goes with the server and port it was
        // trusted for, and none with a server in plain text.)
        let (in_pin, out_pin) = (Pin::for_endpoint(&self.pins.0, &in_host, in_port, self.imap_security), Pin::for_endpoint(&self.pins.1, &out_host, out_port, self.security));
        Some(Servers {
            imap: Endpoint { host: in_host, port: in_port, security: self.imap_security, pinned: in_pin },
            smtp: SmtpEndpoint { host: out_host, port: out_port, security: self.security, pinned: out_pin },
            smtp_username: (out_user != username).then_some(out_user),
            username,
            sent_copy: self.sent_copy,
        })
    }

    /// The password to sign in to `servers` with: the one typed, or,
    /// changing an account and none typed, the one kept, only where the
    /// address, the servers, the certificates trusted and the user names
    /// are the ones it was kept for (a saved password is never sent
    /// anywhere new; saving checks it again, under the list's lock).
    fn password_of(&self, servers: &Servers, address: &str, cx: &Cx<Self>) -> Result<Pass, NoPass> {
        let typed = self.password.read(cx).text().to_owned();
        if !typed.is_empty() {
            return Ok(Pass::Typed(typed));
        }
        let (Some(_), Some(kept)) = (&self.editing, &self.kept) else { return Err(NoPass::Missing) };
        let Some(secret) = kept.secret.clone() else { return Err(NoPass::Missing) };
        if kept.address.eq_ignore_ascii_case(address) && kept.servers.same_sign_in(servers) { Ok(Pass::Kept(secret)) } else { Err(NoPass::Again) }
    }

    /// No password to sign in with, said.
    fn no_password(&mut self, why: NoPass) {
        match why {
            NoPass::Missing => self.problem(Some(Field::Password), words::tr("Type the account’s password."), words::tr("Olo signs in with it to check the servers.")),
            NoPass::Again => {
                self.problem(Some(Field::Password), words::tr("Type the password again."), words::tr("The address, a server or a user name changed, so Olo doesn’t send the saved password there."))
            }
        }
    }

    /// Add Account (Save): both servers signed in to, on a worker.
    fn try_servers(&mut self, cx: &mut Cx<Self>) {
        let Some(servers) = self.typed(cx) else { return };
        let address = self.text(&self.address, cx);
        let pass = match self.password_of(&servers, &address, cx) {
            Ok(p) => p,
            Err(why) => return self.no_password(why),
        };
        self.stage = Stage::Trying;
        // (What it said before, for a refusal to keep.)
        if !self.status.wrong {
            self.before = self.status.clone();
        }
        self.status = Status::trying(&servers.imap.host);
        self.wrong = None;
        self.enable(cx);
        self.attempt += 1;
        self.trying = Arc::new(AtomicBool::new(false));
        self.tried = Some(servers.clone());
        let (attempt, stop) = (self.attempt, self.trying.clone());
        cx.work(
            move || {
                let password = match pass {
                    Pass::Typed(p) => Some(p),
                    Pass::Kept(secret) => olo_mail::password(&secret),
                };
                password.map(|p| servers::try_servers(&servers, &p, &stop))
            },
            move |r| DialogMsg::Tried(attempt, r),
        );
    }

    /// Stop while signing in: back to the servers as they were, no step
    /// after the one under way begun, and its answer let go of when it
    /// comes (each server is left within its time to answer, nothing
    /// sent to it).
    fn stop_trying(&mut self, cx: &mut Cx<Self>) {
        if self.stage != Stage::Trying {
            return;
        }
        self.trying.store(true, Ordering::SeqCst);
        self.attempt += 1;
        self.stage = Stage::Ready;
        self.status = std::mem::take(&mut self.before);
        self.enable(cx);
        cx.invalidate();
    }

    /// Both servers took it: the account saved
    /// ([`servers::save_imap_account`]: a password typed is kept under a
    /// name of its own first, the list then written in one step, and the
    /// last version's password let go of only after; refused where
    /// another account has the address).
    fn keep(&mut self, cx: &mut Cx<Self>) {
        let Some(servers) = self.typed(cx) else { return };
        let address = self.text(&self.address, cx);
        let name = Some(self.text(&self.name, cx)).filter(|n| !n.is_empty()).unwrap_or_else(|| address.rsplit_once('@').map_or(address.clone(), |(_, d)| d.to_owned()));
        let pass = match self.password_of(&servers, &address, cx) {
            Ok(p) => p,
            Err(why) => return self.no_password(why),
        };
        let account = ImapAccount { name, address, servers, secret: None, revision: None };
        // (The save this edit began from: refused where it isn't the
        // saved one any more.)
        let was = self.editing.clone().map(|id| (id, self.kept.as_ref().and_then(|k| k.revision.clone())));
        self.stage = Stage::Saving;
        self.enable(cx);
        cx.work(
            move || {
                let typed = match &pass {
                    Pass::Typed(p) => Some(p.as_str()),
                    // (The one kept, for these very servers.)
                    Pass::Kept(_) => None,
                };
                servers::save_imap_account(was.as_ref().map(|(id, revision)| servers::Edited { id, revision: revision.as_deref() }), account, typed)
            },
            DialogMsg::Kept,
        );
    }

    /// The certificate of a server the system doesn't vouch for, asked
    /// about over the dialog: Cancel the default, so Return never trusts
    /// one.
    fn ask_trust(&mut self, which: Which, security: Security, u: Untrusted, cx: &mut Cx<Self>) {
        // (As 2027-03-14 in every language: strftime's month names are
        // English.)
        let until = jiff::Timestamp::from_second(u.not_after).map(|t| t.strftime("%Y-%m-%d").to_string()).unwrap_or_default();
        let mut message = match &u.was {
            Some(was) => format!(
                "{}\n\n{}",
                olo_kit::tr!(
                    "The certificate of {} has changed since you trusted it. Trust the new one only if you know why it changed, for example because you renewed it yourself. Otherwise someone may be intercepting the connection.",
                    u.host
                ),
                olo_kit::tr!("Previous fingerprint: {}", Untrusted::shown(was))
            ),
            None => olo_kit::tr!(
                "{} shows a certificate that your system doesn’t trust. Trust it only if you know the certificate belongs to this server, for example because you run the server yourself.",
                u.host
            ),
        };
        message.push_str(&format!("\n\n{}: {}\n{}: {}", words::tr("Issued to"), u.subject, words::tr("Issued by"), u.issuer));
        if !until.is_empty() {
            message.push_str(&format!("\n{}: {until}", words::tr("Valid until")));
        }
        message.push_str(&format!("\nSHA-256: {}", Untrusted::shown(&u.sha256)));
        let (send, attempt) = (cx.messenger(), self.attempt);
        let _ = olo_kit::widgets::open_alert(cx, "Trust This Certificate?", "warning", &message, &["Trust This Certificate", "Cancel"], move |chosen, _| {
            send.send(DialogMsg::Trust(attempt, which, security, u.clone(), *chosen == Some(0)));
        });
    }
}

/// Where servers were found, in words.
fn source(from: &Source) -> String {
    match from {
        Source::Known => words::tr("Found in Olo’s list of providers.").into(),
        Source::Domain(d) => olo_kit::tr!("Found in {}’s own mail settings.", d),
        Source::MailServers(d, at) => olo_kit::tr!("{} keeps its mail at {}. These are that provider’s servers.", d, at),
        Source::Dns(d) => olo_kit::tr!("Found in {}’s DNS.", d),
        Source::Guessed => words::tr("Found by trying the usual server names.").into(),
    }
}

impl View for ImapDialog {
    type Message = DialogMsg;

    fn window_closing(&mut self, _: &mut Cx<Self>) {
        // (A search under way stops with the window, however it's closed.)
        self.stop.store(true, Ordering::SeqCst);
    }

    fn message(&mut self, message: DialogMsg, cx: &mut Cx<Self>) {
        match message {
            DialogMsg::Step(n, step) if n == self.look && self.stage == Stage::Looking => self.status.main = step_said(&step),
            DialogMsg::Step(..) => {}
            DialogMsg::Found(n, _) if n != self.look || self.stage != Stage::Looking => {}
            DialogMsg::Found(_, found) => {
                self.stage = Stage::Ready;
                match found {
                    Found::Servers { servers, from, provider, app_passwords } => {
                        self.fill(&servers, cx);
                        if self.text(&self.name, cx).is_empty()
                            && let Some(p) = &provider
                        {
                            let p = p.clone();
                            self.name.update(cx, |f, cx| f.set_text(p, cx));
                        }
                        self.status = Status::found(&from, provider.as_deref(), app_passwords.is_some());
                        // (A domain's own file or DNS naming servers at
                        // another domain: said before anything goes there.)
                        let address = self.text(&self.address, cx);
                        if matches!(from, Source::Domain(_) | Source::Dns(_))
                            && let Some(host) = discover::elsewhere(&servers, &address)
                        {
                            self.status = Status::foreign(&host);
                        }
                        self.app_passwords = app_passwords;
                    }
                    Found::Tab { provider, tab } => {
                        self.status = Status::elsewhere(&provider, &tab);
                        self.stage = Stage::Elsewhere(tab);
                    }
                    Found::SignIn { provider, with } => {
                        self.stage = Stage::Start;
                        self.problem(
                            Some(Field::Address),
                            olo_kit::tr!("{} needs a {} sign-in, which Olo doesn’t have yet.", provider, with),
                            words::tr("Until it does, Mail can’t read this account."),
                        );
                    }
                    Found::Nothing => {
                        self.stage = Stage::Start;
                        self.status = Status::said(words::tr("Olo couldn’t find this address’s servers."), words::tr("Type them below. Your provider’s help pages list them."));
                        self.show_servers(cx);
                    }
                    Found::Stopped => {
                        self.stage = Stage::Start;
                        self.status = Status::start();
                    }
                }
                self.enable(cx);
            }
            DialogMsg::Tried(attempt, _) if attempt != self.attempt || self.stage != Stage::Trying => {}
            DialogMsg::Tried(_, Some(Ok(_))) => self.keep(cx),
            DialogMsg::Tried(_, None) => {
                self.stage = Stage::Ready;
                self.enable(cx);
                self.status = std::mem::take(&mut self.before);
                self.problem(Some(Field::Password), words::tr("Type the account’s password."), words::tr("Its password isn’t in the keyring. Edit the account and type it again."));
            }
            DialogMsg::Tried(_, Some(Err(refused))) if refused.failed().trouble == Trouble::Stopped => {}
            // (Saved and read from now on, its sync to disk unsure: said in
            // the log, the account as saved.)
            DialogMsg::Kept(Err(servers::Saving::Unsure(e))) => {
                tracing::warn!("mail accounts: {e}");
                self.password.update(cx, |f, cx| f.clear_secret(cx));
                cx.close_window();
            }
            DialogMsg::Kept(Ok(())) => {
                self.password.update(cx, |f, cx| f.clear_secret(cx));
                cx.close_window();
            }
            DialogMsg::Kept(Err(servers::Saving::Taken(address))) => {
                self.stage = Stage::Ready;
                self.enable(cx);
                self.status = std::mem::take(&mut self.before);
                self.problem(Some(Field::Address), olo_kit::tr!("{} is set up already.", address), words::tr("Edit that account on the IMAP tab, or type another address."));
            }
            DialogMsg::Kept(Err(servers::Saving::Stale)) => {
                self.stage = Stage::Ready;
                self.enable(cx);
                self.status = std::mem::take(&mut self.before);
                self.problem(None, words::tr("The account was changed elsewhere while you edited it."), words::tr("Close this window and edit the account again."));
            }
            DialogMsg::Kept(Err(servers::Saving::Again)) => {
                self.stage = Stage::Ready;
                self.enable(cx);
                self.status = std::mem::take(&mut self.before);
                self.no_password(NoPass::Again);
            }
            DialogMsg::Kept(Err(servers::Saving::Failed(e) | servers::Saving::Leftover(e))) => {
                self.stage = Stage::Ready;
                self.enable(cx);
                self.status = std::mem::take(&mut self.before);
                self.problem(None, words::tr("Olo couldn’t save the account."), crate::integrations::sentence(&e));
            }
            DialogMsg::Tried(_, Some(Err(refused))) => {
                self.stage = Stage::Ready;
                self.enable(cx);
                self.status = std::mem::take(&mut self.before);
                if let Some(u) = refused.untrusted().cloned() {
                    let which = if matches!(refused, Refused::Imap(_)) { Which::Incoming } else { Which::Outgoing };
                    // (The security this try used for that server.)
                    let security = self.tried.as_ref().map_or(Security::Tls, |t| if which == Which::Incoming { t.imap.security } else { t.smtp.security });
                    self.problem(None, olo_kit::tr!("{}’s certificate isn’t one your system trusts.", u.host), words::tr("Nothing was sent to it."));
                    self.ask_trust(which, security, u, cx);
                } else {
                    let (which, main) = match refused {
                        Refused::Imap(_) => (Which::Incoming, words::tr("Olo couldn’t sign in to the incoming server.")),
                        Refused::Smtp(_) => (Which::Outgoing, words::tr("Olo couldn’t sign in to the outgoing server.")),
                    };
                    let field = match refused.failed().trouble {
                        Trouble::NotFound | Trouble::Unreachable => Some(Field::Server(which, Part::Host)),
                        Trouble::WantsStartTls | Trouble::NoStartTls | Trouble::Tls => Some(Field::Server(which, Part::Port)),
                        Trouble::SignIn | Trouble::Unsendable => Some(Field::Password),
                        Trouble::PlainElsewhere => Some(Field::Server(which, Part::Host)),
                        Trouble::Certificate | Trouble::Other | Trouble::Stopped => None,
                    };
                    self.problem(field, main, crate::imap::said(refused.failed()));
                }
            }
            DialogMsg::Trust(attempt, which, tried, u, yes) => {
                // (Trusted for the try that was refused, the server that
                // showed it, at the port and security it showed it with,
                // and only while those are still the ones typed and chosen,
                // with no other try since: never for the other server of
                // the same name.)
                let (fields, security) = if which == Which::Incoming { (&self.incoming, self.imap_security) } else { (&self.outgoing, self.security) };
                let (host, port) = (self.text(&fields.host, cx), self.text(&fields.port, cx).parse::<u16>().ok());
                let same = attempt == self.attempt && self.stage == Stage::Ready && security == tried && security != Security::Plain;
                if yes && same && host.eq_ignore_ascii_case(&u.host) && port == Some(u.port) {
                    let pin = Some(Pin { host: u.host.clone(), port: u.port, security, sha256: u.sha256.clone() });
                    match which {
                        Which::Incoming => self.pins.0 = pin,
                        Which::Outgoing => self.pins.1 = pin,
                    }
                    self.try_servers(cx);
                }
            }
        }
        self.enable(cx);
        if self.stage == Stage::Account {
            if self.wrong == Some(Field::Password) {
                self.password.focus(cx);
            } else {
                self.address.focus(cx);
            }
        }
        cx.invalidate();
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let p = theme::palette();
        let divider = divider_for(&LABELS);
        let wrong = self.wrong;
        let control = |cx: &Cx<Self>, f: &Child<TextField>, label: &'static str, which: Field| TextControl::new(cx, f).label(label).divider(divider).error(wrong == Some(which));
        let busy = self.stage.busy();

        let server_page = matches!(self.stage, Stage::Ready | Stage::Trying | Stage::Saving);
        let heading = |title: &'static str| div().flex().items_center().gap(px(m::SPACING)).child(StringView::new(title).bold(true)).child(div().flex_1().child(separator()));
        let account = div()
            .flex()
            .flex_col()
            .gap(px(m::STACK))
            .child(heading("Account"))
            .child(TextControl::new(cx, &self.name).label("Name:").divider(divider))
            .child(control(cx, &self.address, "Address:", Field::Address))
            .child(control(cx, &self.password, "Password:", Field::Password))
            .child(div().child(StringView::new("Use an app password if required. Olo saves it in the login keyring.").dim(true).wrap(true).small(true)));

        // The status block: a line, and two for why, the same height whatever
        // they say.
        let line = style::line_row(style::PLAIN_SIZE);
        let ink = if self.status.wrong { style::c(p.failure) } else { style::c(p.panel_text) };
        let spin = style::SPINNER_SIZE;
        let mark: Element = if busy {
            canvas(move |g, b| style::spinner(g, b.center(), spin / 2.0, style::c(theme::palette().panel_text))).w(px(spin)).h(px(spin)).flex_shrink_0().into_element()
        } else {
            div().into_element()
        };
        let action: Element = if self.stage == Stage::Looking {
            Button::new("Stop").id("imap-stop").on_click(cx.listener(|v: &mut ImapDialog, _: &ClickEvent, cx| v.stop_looking(cx))).into_element()
        } else if self.stage == Stage::Trying {
            Button::new("Stop").id("imap-stop").on_click(cx.listener(|v: &mut ImapDialog, _: &ClickEvent, cx| v.stop_trying(cx))).into_element()
        } else if let (Some(url), Stage::Ready) = (self.app_passwords.clone(), &self.stage) {
            Button::new("Make an App Password…")
                .id("imap-app-password")
                .on_click(move |_: &ClickEvent, _| {
                    let _ = olo_xdg::open::open(&olo_xdg::open::Target::Url(url.clone()));
                })
                .into_element()
        } else {
            div().into_element()
        };
        // (The words flush with the fields' labels; the spinner on the
        // right, by Stop, so they don't move when it comes and goes.)
        let status = div()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(m::SPACING))
            .min_h(px(3.0 * line + m::TIGHT))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(StringView::new(SharedString::from(self.status.main.clone())).color(ink).wrap(true))
                    .child(StringView::new(SharedString::from(self.status.sub.clone())).dim(true).wrap(true)),
            )
            .child(div().flex().flex_row().items_center().gap(px(m::SPACING)).child(mark).child(action));

        // (Security chosen for each server: TLS for IMAP, TLS or
        // STARTTLS for SMTP, and "None" for a server on this computer
        // alone, Proton Bridge, which is spoken to in plain text.)
        let menu = |id: &'static str, offered: &[Security], now: Security| {
            let options: Vec<SharedString> = offered.iter().map(|s| SharedString::from(words::tr(security_said(*s)).to_owned())).collect();
            let chosen = offered.iter().position(|s| *s == now).unwrap_or(0);
            MenuField::new(id, options, chosen).name(if id == "imap-in-security" { "Incoming (IMAP)" } else { "Outgoing (SMTP)" }).enabled(self.stage == Stage::Ready)
        };
        let pick_in = cx.listener(|v: &mut ImapDialog, i: &usize, cx| {
            let now = IMAP_SECURITY.get(*i).copied().unwrap_or(Security::Tls);
            // (The port goes with it while it holds the other's.)
            let port = v.incoming.port.read(cx).text().trim().parse::<u16>().ok();
            let imap_port = |s: Security| if s == Security::Plain { 143 } else { servers::IMAPS };
            if port.is_none() || port == Some(imap_port(v.imap_security)) {
                let p = imap_port(now).to_string();
                v.incoming.port.update(cx, |f, cx| f.set_text(p, cx));
            }
            v.imap_security = now;
            cx.invalidate();
        });
        let pick_out = cx.listener(|v: &mut ImapDialog, i: &usize, cx| {
            let now = SMTP_SECURITY.get(*i).copied().unwrap_or(Security::Tls);
            let port = v.outgoing.port.read(cx).text().trim().parse::<u16>().ok();
            if port.is_none() || port == Some(v.security.port()) {
                let p = now.port().to_string();
                v.outgoing.port.update(cx, |f, cx| f.set_text(p, cx));
            }
            v.security = now;
            cx.invalidate();
        });
        let imap_security = menu("imap-in-security", &IMAP_SECURITY, self.imap_security).on_change(pick_in).into_element();
        let security = menu("imap-security", &SMTP_SECURITY, self.security).on_change(pick_out).into_element();
        let divider = divider_for(&["Server:", "Port:", "Security:", "User name:"]);
        let row = |label: &'static str, a: Element, b: Element| {
            div().flex().items_center().gap(px(m::SPACING)).child(div().w(px(divider)).child(StringView::new(label))).child(div().flex_1().min_w_0().child(a)).child(div().flex_1().min_w_0().child(b))
        };
        let pair = |part: Part, label| {
            let entry = |fields: &ServerFields, which| TextControl::new(cx, fields.of(part)).error(wrong == Some(Field::Server(which, part))).into_element();
            row(label, entry(&self.incoming, Which::Incoming), entry(&self.outgoing, Which::Outgoing))
        };
        let servers = div()
            .flex()
            .flex_col()
            .gap(px(m::STACK))
            .child(heading("Servers"))
            .child(row("", StringView::new("Incoming (IMAP)").bold(true).into_element(), StringView::new("Outgoing (SMTP)").bold(true).into_element()))
            .child(pair(Part::Host, "Server:"))
            .child(pair(Part::Port, "Port:"))
            .child(row("Security:", imap_security, security))
            .child(pair(Part::User, "User name:"));
        let previous = if server_page {
            Button::new("Back")
                .enabled(!busy)
                .on_click(cx.listener(|v: &mut ImapDialog, _: &ClickEvent, cx| {
                    v.stage = Stage::Account;
                    v.enable(cx);
                    v.password.focus(cx);
                    cx.invalidate();
                }))
                .into_element()
        } else if self.stage == Stage::Start {
            Button::new("Server Settings…")
                .on_click(cx.listener(|v: &mut ImapDialog, _: &ClickEvent, cx| {
                    v.status = Status::said(words::tr("Review both servers before Olo connects."), "");
                    v.wrong = None;
                    v.show_servers(cx);
                }))
                .into_element()
        } else {
            div().into_element()
        };
        let default = match &self.stage {
            Stage::Start | Stage::Account | Stage::Looking => words::tr("Continue").to_owned(),
            Stage::Elsewhere(tab) => olo_kit::tr!("Open the {} Tab", tab),
            _ if self.editing.is_some() => words::tr("Save").to_owned(),
            _ => words::tr("Add Account").to_owned(),
        };
        let bw = ["Cancel", "Continue", "Add Account"].iter().map(|b| button_width(b, false)).fold(0.0, f32::max);
        let footer = div()
            .flex()
            .flex_row()
            .justify_end()
            .gap(px(m::SPACING))
            .pt(px(m::TIGHT))
            .child(previous)
            .child(div().flex_1())
            // (Not while the account is being kept: it would be kept all
            // the same, with the dialog gone.)
            .child(Button::new("Cancel").id("imap-cancel").min_width(bw).enabled(self.stage != Stage::Saving).on_click(cx.listener(|v: &mut ImapDialog, _: &ClickEvent, cx| v.cancel(cx))))
            .child(Button::new(default).id("imap-go").default(true).enabled(!busy).min_width(bw).on_click(cx.listener(|v: &mut ImapDialog, _: &ClickEvent, cx| v.go(cx))));

        div()
            .p(px(m::WINDOW_INSET))
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .on_key_down(cx.listener(|v: &mut ImapDialog, e: &KeyDownEvent, cx| {
                if e.keystroke.key == "escape" {
                    cx.stop_propagation();
                    v.cancel(cx);
                }
            }))
            .child(if server_page { servers } else { account })
            .child(status)
            .child(separator())
            .child(footer)
            .into_element()
    }
}

#[cfg(test)]
#[test]
#[ignore = "live: rendering, headless windows"]
fn ui_lint_imap_missing_password_returns_to_the_account() {
    let mut lint = olo_kit::lint::Lint::new();
    // Both servers are filled in, but the account has no saved or typed password.
    let nodes = lint.tree_after(
        &options(false),
        |cx| ImapDialog::made_up(MadeUp::Found, cx),
        |_, cx| {
            let add = cx.agent_nodes().into_iter().find(|n| n.name.as_ref().is_some_and(|s| s.as_ref() == words::tr("Add Account"))).expect("Add Account");
            cx.click_at(add.bounds.center());
        },
    );
    assert!(nodes.iter().any(|n| n.name.as_deref() == Some(words::tr("Password")) && n.enabled && n.focused));
    assert!(nodes.iter().any(|n| n.value.as_deref() == Some("ada.lovelace@analytical-engine.example")));
    assert!(!nodes.iter().any(|n| n.name.as_deref() == Some(words::tr("Incoming server"))));
}
