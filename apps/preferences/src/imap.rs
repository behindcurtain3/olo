//! Integrations ▸ IMAP: Mail's accounts on any IMAP and SMTP server
//! (mailbox.org, Posteo, iCloud with an app password, a domain of one's
//! own), beside Google's and Fastmail's tabs. Named for its protocol, as
//! CalDAV's is. The tab lists the accounts and how each stands, problems
//! first, and keeps its height: an account is added or changed in a
//! dialog of its own (`imap_dialog.rs`). Each is tried when the tab is
//! first shown (not before: Integrations opened on another tab asks no
//! IMAP server anything) and on Check Again, on a worker: signed in to
//! both servers, nothing sent. The tab follows Mail's list of them (`olo_mail::servers`), so
//! one the dialog adds shows at once.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use olo_kit::{
    Cx, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _, div, metrics as m, px, style, theme,
    widgets::{Button, StringView, Tone, alert_card},
};
use olo_mail::{Failed, ImapAccount, Trouble, servers};
use olo_sync::Mutex;

use crate::{
    Msg, PanelView,
    form::Ui,
    integrations::{
        accounts::{Row, Table},
        sentence,
    },
};

/// How an account stands.
#[derive(Clone, Debug, PartialEq)]
enum Stands {
    Checking,
    /// Signed in to both servers: how many mailboxes it has.
    Connected(usize),
    /// Its password isn't in the keyring.
    NoPassword,
    Failed(Failed),
}

impl Stands {
    fn wrong(&self) -> bool {
        matches!(self, Stands::NoPassword | Stands::Failed(_))
    }
}

type Listed = Arc<Mutex<Option<Vec<(ImapAccount, Stands)>>>>;

pub struct State {
    table: Table,
    /// A check fills in each result in account order. The table puts problems first.
    accounts: Listed,
    /// When they were last tried ("14:05").
    checked: Arc<Mutex<Option<String>>>,
    /// Which check is the one shown: a new one, or the tab going, moves
    /// it on, and a check whose number it no longer is stops and writes
    /// nothing more.
    round: Arc<AtomicU64>,
    /// Whether the tab has been shown, and its checks begun.
    started: bool,
    /// The account whose Remove is being confirmed: its id, and the save
    /// shown when it was asked ([`ImapAccount::revision`]), which alone is
    /// removed.
    removing: Option<(String, Option<String>)>,
    /// Why the last Remove failed, said under the list until the next.
    unremoved: Arc<Mutex<Option<String>>>,
    proxy: olo_kit::Proxy,
    /// Mail's list of IMAP accounts, followed.
    _watch: Option<olo_kit::watch::Watch>,
}

fn state_of(v: &mut PanelView) -> Option<&mut State> {
    crate::integrations::state_of(v).map(|i| &mut i.imap)
}

/// Why a server couldn't be signed in to, in the person's language. The
/// dialog says it too, under the field it's about.
pub(crate) fn said(f: &Failed) -> String {
    let host = f.host.as_str();
    match f.trouble {
        Trouble::NotFound => olo_kit::tr!("{} couldn’t be found. Check the server’s name.", host),
        Trouble::Unreachable => olo_kit::tr!("{} didn’t answer. Check the port, or try again later.", host),
        Trouble::WantsStartTls => olo_kit::words::tr("Port 143 wants STARTTLS, which Olo doesn’t use for IMAP.").into(),
        Trouble::NoStartTls => olo_kit::tr!("{} doesn’t offer STARTTLS on this port. Use TLS on port 465 if it has it.", host),
        Trouble::Tls => olo_kit::tr!("Olo couldn’t make a secure connection to {}. Check the port and security.", host),
        Trouble::Certificate => olo_kit::tr!("{}’s certificate isn’t one your system trusts.", host),
        Trouble::SignIn if f.said.is_empty() => olo_kit::tr!("{} didn’t take the user name and password.", host),
        Trouble::SignIn => olo_kit::tr!("{} didn’t take the user name and password ({}).", host, f.said),
        Trouble::Unsendable => olo_kit::words::tr("The user name or password has a line break or another control character in it. Type it again.").into(),
        Trouble::PlainElsewhere => olo_kit::tr!("{} isn’t on this computer. Olo uses no security only for a server on this computer.", host),
        Trouble::Stopped => olo_kit::words::tr("Stopped.").into(),
        // (The engine's own words, in English: what went wrong is not
        // one of the kinds above, and the words name it.)
        Trouble::Other => sentence(&f.why),
    }
}

/// Read the accounts, and try each, on a worker, as check number `mine`
/// of `round`: one started since, or the tab closed, stops it.
fn check(accounts: Listed, checked: Arc<Mutex<Option<String>>>, round: Arc<AtomicU64>, proxy: olo_kit::Proxy) {
    let mine = round.fetch_add(1, Ordering::SeqCst) + 1;
    let current = move || round.load(Ordering::SeqCst) == mine;
    std::thread::spawn(move || {
        let listed = servers::imap_accounts();
        if !current() {
            return;
        }
        *accounts.lock().unwrap() = Some(listed.iter().map(|a| (a.clone(), Stands::Checking)).collect());
        proxy.send(Msg::Redraw);
        for a in listed {
            let now = match a.secret.as_deref().and_then(olo_mail::password) {
                None => Stands::NoPassword,
                Some(password) => match servers::try_servers(&a.servers, &password, &AtomicBool::new(false)) {
                    Ok(boxes) => Stands::Connected(boxes),
                    Err(e) => Stands::Failed(e.failed().clone()),
                },
            };
            // (Each server is let go of within its time to answer; what
            // a check found after a newer one began is not shown.)
            if !current() {
                return;
            }
            if let Some(list) = accounts.lock().unwrap().as_mut()
                && let Some(entry) = list.iter_mut().find(|(b, _)| b.address == a.address)
            {
                entry.1 = now;
            }
            proxy.send(Msg::Redraw);
        }
        *checked.lock().unwrap() = Some(jiff::Zoned::now().strftime("%H:%M").to_string());
        proxy.send(Msg::Redraw);
    });
}

impl State {
    pub fn new() -> State {
        let mut st = State {
            table: Table::new(),
            accounts: Arc::default(),
            checked: Arc::default(),
            round: Arc::default(),
            started: false,
            unremoved: Arc::default(),
            removing: None,
            proxy: olo_kit::proxy(),
            _watch: None,
        };
        // (Tests, the layout lint, never read the keyring or the network.)
        if cfg!(test) {
            let made_up = |name: &str, address: &str, host: &str| ImapAccount {
                name: name.into(),
                address: address.into(),
                servers: olo_mail::Servers {
                    imap: olo_mail::Endpoint { host: format!("imap.{host}"), port: 993, security: olo_mail::Security::Tls, pinned: None },
                    smtp: olo_mail::SmtpEndpoint { host: format!("smtp.{host}"), port: 465, security: olo_mail::Security::Tls, pinned: None },
                    username: address.into(),
                    smtp_username: None,
                    sent_copy: olo_mail::SentCopy::Detect,
                },
                secret: None,
                revision: None,
            };
            *st.accounts.lock().unwrap() = Some(vec![
                (made_up("mailbox.org", "ada@lovelace.example", "mailbox.org"), Stands::Connected(14)),
                (
                    made_up("Posteo", "ada@posteo.example", "posteo.example"),
                    Stands::Failed(Failed {
                        trouble: Trouble::SignIn,
                        host: "imap.posteo.example".into(),
                        why: "imap.posteo.example didn’t take the user name and password (NO [AUTHENTICATIONFAILED] Authentication failed)".into(),
                        said: "NO [AUTHENTICATIONFAILED] Authentication failed".into(),
                        untrusted: None,
                    }),
                ),
            ]);
            *st.checked.lock().unwrap() = Some("14:05".into());
            st.started = true;
        }
        st
    }

    /// The tab shown for the first time: the accounts tried, and Mail's
    /// list of them followed from now on.
    fn start(&mut self) {
        self.started = true;
        self.check();
        let (accounts, checked, round, proxy) = (self.accounts.clone(), self.checked.clone(), self.round.clone(), self.proxy.clone());
        self._watch = olo_kit::watch::watch([servers::path()], move |_| check(accounts.clone(), checked.clone(), round.clone(), proxy.clone()));
    }

    fn check(&self) {
        check(self.accounts.clone(), self.checked.clone(), self.round.clone(), self.proxy.clone());
    }

    /// An account off the list, its password out of the keyring (Mail lets
    /// go of what it kept of its mail). Its row goes when the list saved
    /// says so (the list is followed); where it couldn't be saved, the row
    /// stays and why is said under the list.
    /// The save of account `id` shown now.
    fn revision_of(&self, id: &str) -> Option<String> {
        self.accounts.lock().unwrap().as_ref().and_then(|l| l.iter().find(|(a, _)| a.account().is(id)).and_then(|(a, _)| a.revision.clone()))
    }

    fn remove(&mut self, id: String, revision: Option<String>) {
        self.table.clear();
        self.removing = None;
        *self.unremoved.lock().unwrap() = None;
        // (The save shown when Remove was asked: one changed since, even
        // while the question was open, isn't removed unseen.)
        let (unremoved, proxy) = (self.unremoved.clone(), self.proxy.clone());
        std::thread::spawn(move || {
            let said = match servers::remove_imap_account(servers::Edited { id: &id, revision: revision.as_deref() }) {
                Ok(()) => return,
                Err(servers::Saving::Stale) => olo_kit::words::tr("The account was changed elsewhere, so Olo didn’t remove it.").into(),
                Err(servers::Saving::Unsure(e)) => olo_kit::tr!("The account is removed, but Olo couldn’t make sure of it on disk. {}", crate::integrations::sentence(&e)),
                Err(servers::Saving::Leftover(e)) => olo_kit::tr!("The account is removed, but Olo couldn’t take its password out of the keyring. {}", crate::integrations::sentence(&e)),
                Err(e) => olo_kit::tr!("Olo couldn’t remove the account. {}", crate::integrations::sentence(&e.to_string())),
            };
            tracing::warn!("mail accounts: couldn’t remove {id}: {said}");
            *unremoved.lock().unwrap() = Some(said);
            proxy.send(Msg::Redraw);
        });
    }
}

impl Drop for State {
    /// The tab gone: a check under way stops at its next account.
    fn drop(&mut self) {
        self.round.fetch_add(1, Ordering::SeqCst);
    }
}

fn act(ui: &Ui, f: impl Fn(&mut State, &mut Cx<PanelView>) + 'static) -> impl Fn(&olo_kit::ClickEvent, &mut olo_kit::WindowCx) + 'static {
    ui.on_click_view(move |v, cx| {
        if let Some(st) = state_of(v) {
            f(st, cx);
        }
        cx.notify();
    })
}

pub fn ui(ui: &mut Ui, st: &mut State) {
    if !st.started {
        st.start();
    }
    let listed = st.accounts.lock().unwrap().clone();
    let checked = st.checked.lock().unwrap().clone();
    let mut items = Vec::new();
    let list = listed.as_deref().unwrap_or_default();
    let checking = list.iter().any(|(_, s)| *s == Stands::Checking);
    items.push(StringView::new("Mail sends through SMTP and receives through IMAP.").dim(true).wrap(true).into_element());
    let rows = list
        .iter()
        .map(|(a, s)| {
            let (status, detail) = match s {
                Stands::Checking => (olo_kit::words::tr("Checking…").to_owned(), a.servers.imap.host.clone()),
                Stands::Connected(n) => (olo_kit::words::count(*n as u64, "Connected, {n} mailbox", "Connected, {n} mailboxes"), a.servers.imap.host.clone()),
                Stands::NoPassword => (olo_kit::words::tr("Can’t sign in").to_owned(), olo_kit::words::tr("Its password isn’t in the keyring. Edit the account and type it again.").to_owned()),
                Stands::Failed(f) => (olo_kit::words::tr("Can’t sign in").to_owned(), said(f)),
            };
            Row {
                id: a.account().id(),
                name: format!("{} · {}", a.name, if s.wrong() { &status } else { &a.address }),
                detail,
                used: olo_kit::words::tr("Mail").to_owned(),
                status,
                problem: s.wrong(),
            }
        })
        .collect();
    let selected = st.table.show(ui, &mut items, "IMAP", rows, listed.is_none(), Some(|id| crate::imap_dialog::open(Some(id))));
    // Remove Account, asked in place as an alert is: Cancel the default,
    // Return's and Escape's, so a stray key never removes an account.
    if let Some((id, revision)) = st.removing.clone() {
        let name = list.iter().find(|(a, _)| a.account().is(&id)).map(|(a, _)| a.name.clone()).unwrap_or_default();
        let gone = (id.clone(), revision);
        let escape = ui.on_view(|v, e: &olo_kit::KeyDownEvent, cx| {
            if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() {
                if let Some(st) = state_of(v) {
                    st.removing = None;
                }
                cx.stop_propagation();
                cx.notify();
            }
        });
        let actions = olo_kit::widgets::button_row()
            .on_window_key_down(escape)
            .child(Button::new("Remove Account").id("imap-remove-yes").on_click(act(ui, move |st, _| st.remove(gone.0.clone(), gone.1.clone()))))
            .child(Button::new("Cancel").id("imap-remove-cancel").default(true).on_click(act(ui, |st, _| st.removing = None)))
            .into_element();
        items.push(alert_card(Tone::Warning, olo_kit::tr!("Remove “{}”?", name), olo_kit::words::tr("Mail stops reading this account. Its mail stays on the server."), actions));
    }
    let edit = selected.clone();
    let remove = selected.clone();
    if let Some(t) = checked {
        items.push(StringView::new(olo_kit::tr!("Checked {}", t)).dim(true).into_element());
    }
    let footer = div()
        .flex_wrap()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(m::SPACING))
        .pt(px(m::TIGHT))
        .child(Button::new("Add Account…").id("imap-add").on_click(|_: &olo_kit::ClickEvent, _| crate::imap_dialog::open(None)))
        .child(Button::new("Edit…").id("imap-edit").enabled(selected.is_some()).on_click(move |_: &olo_kit::ClickEvent, _| crate::imap_dialog::open(edit.clone())))
        .child(
            Button::new("Remove")
                .id("imap-remove")
                .enabled(selected.is_some() && st.removing.is_none())
                .on_click(act(ui, move |st, _| st.removing = remove.clone().map(|id| (id.clone(), st.revision_of(&id))))),
        )
        .child(div().flex_1())
        .child(Button::new("Check Again").id("imap-check").enabled(!checking && !list.is_empty()).on_click(act(ui, |st, _| st.check())));
    if let Some(why) = st.unremoved.lock().unwrap().clone() {
        items.push(StringView::new(why).wrap(true).color(style::c(theme::palette().failure)).into_element());
    }
    items.push(footer.into_element());
    crate::windows::section(ui, "IMAP", items);
}
