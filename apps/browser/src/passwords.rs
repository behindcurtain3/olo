//! Browser keeps the current field ticket and an account choice. Only
//! Passwords holds the vault. A menu selection never submits a form.

use super::{
    Browser, Msg, next_id,
    session::{Edit, clean_title},
};
use olo_browser_engine::Action;
use olo_keychain::{CallError, Card, Login, Request, Response};
use olo_kit::{Bounds, Cx, Pixels, agent, point, px, size, words::tr};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

mod codes;
mod popup;
mod save;
mod setup;
pub use codes::Message;
pub use popup::Popup;
pub use save::Decision;
use save::Submission;

pub static AVAILABLE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| olo_xdg::find_program("olo-passwords").is_some());
const USERNAME: u8 = 1;
const PASSWORD: u8 = 2;
const NEW_PASSWORD: u8 = 3;
const CODE: u8 = 4;
const UNLABELLED: u8 = 5;

const CARD: u8 = 6;
const COMBINED: u8 = 7;
const CARD_FRAMES: u8 = 8;
const SIGN_IN_WINDOW: Duration = Duration::from_secs(180);

#[derive(Clone, Deserialize, Default, Eq, PartialEq)]
#[serde(default)]
struct Details {
    key: String,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    offset_x: i32,
    offset_y: i32,
    main: bool,
    space: u64,
    document: u64,
    empty: bool,
    combined: bool,
    card_frames: bool,
    webauthn: bool,
    declared: bool,
    sms: bool,
    mail: bool,
    app: bool,
    digits: Option<u32>,
    shown: Vec<String>,
}

#[derive(Clone, Eq, PartialEq)]
pub struct Field {
    ticket: u64,
    origin: String,
    purpose: u8,
    digest: Vec<u8>,
    info: Details,
}

impl Field {
    pub fn new(ticket: u64, origin: String, purpose: u8, key: String) -> Option<Self> {
        if ticket == 0 || origin.is_empty() || !(USERNAME..=CARD).contains(&purpose) || key.len() > 9216 {
            return None;
        }
        let mut info: Details = serde_json::from_str(&key).ok()?;
        if info.width <= 0 || info.height <= 0 || info.key.is_empty() || info.shown.len() > 12 {
            return None;
        }
        info.combined &= matches!(purpose, USERNAME | PASSWORD);
        let digest = Sha256::digest(std::mem::take(&mut info.key).as_bytes()).to_vec();
        Some(Self { ticket, origin, purpose, digest, info })
    }
    pub fn sensitive(&self) -> bool {
        matches!(self.purpose, NEW_PASSWORD | PASSWORD | CODE | CARD)
    }
    fn learned(&self, v: &Browser) -> bool {
        v.library.username_fields.contains(&(self.origin.clone(), self.digest.clone()))
    }
    fn allows_totp(&self) -> bool {
        self.purpose == CODE && !self.info.sms && !self.info.mail
    }
    pub fn matches_passkey(&self, origin: &str, space: u64, document: u64) -> bool {
        self.passkeys() && self.origin == origin && (self.info.space, self.info.document) == (space, document)
    }
    pub fn passkeys(&self) -> bool {
        self.info.webauthn && matches!(self.purpose, USERNAME | PASSWORD)
    }
    fn shown(&self, name: &str) -> bool {
        !name.is_empty() && self.info.shown.iter().any(|n| n.trim().eq_ignore_ascii_case(name.trim()))
    }
    fn anchor(&self, v: &Browser) -> Option<Bounds<Pixels>> {
        let viewport = v.page.viewport?;
        let scale = viewport.scale as f32;
        let x = self.info.x.checked_add(self.info.offset_x)?;
        let y = self.info.y.checked_add(self.info.offset_y)?;
        let right = x.checked_add(self.info.width)?.min(viewport.width as i32);
        let bottom = y.checked_add(self.info.height)?.min(viewport.height as i32);
        let x = x.max(0);
        let y = y.max(0);
        if right <= x || bottom <= y || scale <= 0. {
            return None;
        }
        let pos = v.page.origin();
        Some(Bounds { origin: point(pos.x + px(x as f32 / scale), pos.y + px(y as f32 / scale)), size: size(px((right - x) as f32 / scale), px((bottom - y) as f32 / scale)) })
    }
}

#[derive(Default)]
struct Waiting {
    cancelled: bool,
    stream: Option<UnixStream>,
}

#[derive(Clone, Default)]
pub struct Client(Arc<Mutex<Waiting>>);

impl Client {
    pub fn cancel(&self) {
        let mut pending = self.0.lock().unwrap();
        pending.cancelled = true;
        if let Some(stream) = pending.stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    fn cancelled(&self) -> bool {
        self.0.lock().unwrap().cancelled
    }

    pub fn call(&self, request: &Request) -> Result<Response, CallError> {
        if self.cancelled() {
            return Ok(Response::Declined);
        }
        let result = olo_keychain::call_keeping(request, |stream| {
            let mut pending = self.0.lock().unwrap();
            if pending.cancelled {
                let _ = stream.shutdown(Shutdown::Both);
            } else {
                pending.stream = Some(stream);
            }
        });
        self.0.lock().unwrap().stream.take();
        result
    }

    pub fn ask(&self, request: &Request) -> Result<Response, CallError> {
        let mut result = self.call(request);
        if matches!(result, Err(CallError::NotRunning))
            && !self.cancelled()
            && let Some(program) = olo_xdg::find_program("olo-passwords")
        {
            olo_xdg::open::spawn(&[program.into_os_string()]).map_err(CallError::Io)?;
            let deadline = Instant::now() + Duration::from_secs(10);
            while !self.cancelled() && Instant::now() < deadline && matches!(result, Err(CallError::NotRunning)) {
                std::thread::sleep(Duration::from_millis(150));
                result = self.call(request);
            }
        }
        result
    }
}

pub enum Reply {
    Account(Box<Response>),
    Unavailable,
    Generated(Zeroizing<String>),
}

#[derive(Clone, PartialEq, Eq)]
struct Account {
    vault: String,
    id: String,
}
impl From<&Login> for Account {
    fn from(login: &Login) -> Self {
        Self { vault: login.vault.clone(), id: login.id.clone() }
    }
}
impl Account {
    fn matches(&self, login: &Login) -> bool {
        self.vault == login.vault && self.id == login.id
    }
}

// Remember only opaque item IDs, only in this profile, until it closes.
#[derive(Default)]
pub struct Recent(Mutex<VecDeque<(String, Account)>>);

impl Recent {
    fn chosen(&self, origin: &str) -> Option<Account> {
        self.0.lock().unwrap().iter().find(|(site, _)| site == origin).map(|(_, who)| who.clone())
    }
    fn remember(&self, origin: &str, account: Account) {
        let mut entries = self.0.lock().unwrap();
        entries.retain(|(site, _)| site != origin);
        entries.push_front((origin.into(), account));
        entries.truncate(128);
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Part {
    Autofill,
    Username,
    Password,
    Code,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Choice {
    Login(usize, Part),
    Card(usize),
    Passkey(usize),
    Generate,
    Unlock,
    Open,
    Retry,
    More,
    Message(u64),
}

struct Picked {
    origin: String,
    account: Account,
    username: Zeroizing<String>,
    at: Instant,
    next: Option<Part>,
    generation: u64,
}

impl Picked {
    fn valid(&self, origin: &str, now: Instant) -> bool {
        self.origin == origin && now.saturating_duration_since(self.at) < SIGN_IN_WINDOW
    }
    fn continuation(&self, field: &Field, document: u64, accounts: &[Login], now: Instant) -> Option<Choice> {
        if !self.valid(&field.origin, now)
            || !field.info.main
            || !field.info.empty
            || document < self.generation
            || document > self.generation.saturating_add(1)
            || !field.info.shown.is_empty() && !field.shown(&self.username)
        {
            return None;
        }
        let index = accounts.iter().position(|a| self.account.matches(a) && a.username == *self.username)?;
        let part = match self.next? {
            Part::Password if field.purpose == PASSWORD && !field.info.combined => Part::Password,
            Part::Code if field.allows_totp() && accounts[index].otp => Part::Code,
            _ => return None,
        };
        Some(Choice::Login(index, part))
    }
}

#[derive(Clone, Copy)]
enum Task {
    List,
    Unlock,
    CodeOffer(usize),
    Fill(Choice, bool),
}

struct Pending {
    id: u64,
    client: Client,
    task: Task,
    returned: Option<Reply>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.client.cancel();
    }
}

#[derive(Default)]
struct Suggestions {
    menu: Option<popup::MenuVisit>,
    lookup: u64,
    accounts: Vec<Login>,
    cards: Vec<Card>,
    locked: bool,
    failed: bool,
    requested: bool,
    dismissed: bool,
    code: Option<usize>,
    pending: Option<Pending>,
    phone: Option<codes::Waiting>,
}

enum Receipt {
    Login(Picked),
    Code(Account),
    Message(codes::Receipt),
    Card(Zeroizing<String>),
    Other,
}

struct Applying {
    field: Field,
    receipt: Receipt,
    expiry: olo_kit::TimerId,
}

#[derive(Default)]
pub struct LoginState {
    pub field: Option<Field>,
    picked: Option<Picked>,
    applying: Option<Applying>,
    scan: setup::Scan,
    submission: Option<Submission>,
    generated: Option<(u64, Zeroizing<String>)>,
    suggestions: Suggestions,
    pub conditional: Option<Box<crate::passkeys::Sheet>>,
    code_dismissed: Option<(String, Instant)>,
}

impl LoginState {
    pub fn authorizing_field(&self) -> bool {
        self.suggestions.pending.as_ref().is_some_and(|p| matches!(p.task, Task::Unlock)) || self.confirming_passkey()
    }

    pub fn protecting(&self) -> bool {
        self.scan.protected() || self.applying.is_some() || self.conditional.is_some() || self.field.as_ref().is_some_and(|f| f.sensitive() || f.purpose == USERNAME || self.suggestions.requested)
    }
    fn stop_fill(&mut self, cx: &mut Cx<Browser>) {
        if let Some(fill) = self.applying.take() {
            cx.cancel(fill.expiry);
        }
    }
    pub fn forget_field(&mut self) {
        self.suggestions = Suggestions::default();
        self.field = None;
    }
    pub fn navigate(&mut self, origin: &str, document: u64, cx: &mut Cx<Browser>) {
        self.forget_field();
        self.stop_fill(cx);
        self.scan.reset(cx);
        self.conditional = None;
        self.generated = None;
        if self.picked.as_ref().is_some_and(|p| !p.valid(origin, Instant::now()) || document > p.generation.saturating_add(1)) {
            self.picked = None;
        }
        if self.submission.as_ref().is_some_and(|offer| offer.origin != origin || offer.document != document) {
            self.clear_offer(cx);
        }
    }
    pub fn leave(&mut self, cx: &mut Cx<Browser>) {
        self.forget_field();
        self.stop_fill(cx);
        self.scan.reset(cx);
        self.conditional = None;
        self.picked = None;
        self.generated = None;
        self.clear_offer(cx);
    }
    fn preferred_code(&self, field: &Field, recent: Option<&Account>) -> Option<usize> {
        if !field.allows_totp() || self.code_dismissed.as_ref().is_some_and(|(origin, when)| *origin == field.origin && when.elapsed() < Duration::from_secs(600)) {
            return None;
        }
        let accounts = &self.suggestions.accounts;
        // The vault may have changed since the last fill. Only a login
        // that still has a code can take precedence over the next choice.
        let picked = self.picked.as_ref().filter(|p| p.valid(&field.origin, Instant::now())).map(|p| &p.account);
        for account in picked.into_iter().chain(recent) {
            if let Some(index) = accounts.iter().position(|a| a.otp && account.matches(a)) {
                return Some(index);
            }
        }
        let mut eligible = accounts.iter().enumerate().filter(|(_, a)| a.otp);
        let index = eligible.next()?.0;
        eligible.next().is_none().then_some(index)
    }
}

impl Browser {
    // After a fill, WebContent keeps the field focused but retires its ticket.
    // Editing that field must cancel the choice even without another focus event.
    pub fn interrupt_sign_in(&mut self, cx: &mut Cx<Self>) {
        if self.tab().login.confirming_passkey() {
            self.cancel_conditional(cx);
        }
        if self.tab().login.field.is_some() {
            self.dismiss_suggestions(cx);
        }
        let login = &mut self.tab_mut().login;
        login.picked = None;
        if login.applying.is_some() {
            login.stop_fill(cx);
            self.sync_protection(cx);
        }
    }

    pub fn field_focus(&mut self, i: usize, field: Option<Field>, cx: &mut Cx<Self>) {
        let field = field.filter(|f| !self.profile.private && !self.profile.agent && f.origin == self.tabs[i].origin());
        if self.tabs[i].login.field == field {
            return;
        }
        if i == self.selected {
            self.close_suggestions(cx);
            self.passkey_field_changed(field.as_ref(), cx);
        }
        let tab = &mut self.tabs[i];
        tab.login.forget_field();
        tab.login.stop_fill(cx);
        if let Some(field) = &field
            && let Some(picked) = &mut tab.login.picked
        {
            // Do not offer a previous choice again if focus moved to an
            // unrelated form partway through the next step.
            if !field.info.main || !matches!((picked.next, field.purpose), (Some(Part::Password), PASSWORD) | (Some(Part::Code), CODE)) {
                picked.next = None;
            }
        }
        tab.login.field = field;
        if i != self.selected {
            return;
        }
        self.sync_protection(cx);
        cx.invalidate();
        if self.can_fill(true) && cx.is_window_active() && self.page.focus.is_focused(cx) {
            self.lookup_fields(false, cx);
        } else if self.can_fill(false) && cx.is_window_active() && self.page.focus.is_focused(cx) {
            // Keep an unlabelled text field quiet until the user asks for
            // Passwords. It can only learn a username.
            self.tab_mut().login.suggestions.dismissed = true;
        }
    }

    pub fn can_fill(&self, suggested: bool) -> bool {
        crate::preferences::options().accounts
            && self.showing_page()
            && !self.profile.agent
            && !self.profile.private
            && !self.editing
            && !self.finding
            && self.tab().login.field.as_ref().is_some_and(|f| f.origin == self.tab().origin() && (!suggested || f.purpose != UNLABELLED || f.learned(self)))
    }

    pub fn field_ready(&self, cx: &Cx<Self>) -> bool {
        cx.is_window_active()
            && self.page.focus.is_focused(cx)
            && self.can_fill(false)
            && !agent::invoking()
            && !crate::capture::locked()
            && self.tab().login.field.as_ref().is_some_and(|field| field.anchor(self).is_some())
    }

    pub fn open_logins(&mut self, cx: &mut Cx<Self>) {
        if !self.can_fill(false) || agent::invoking() || !cx.is_window_active() {
            return;
        }
        self.page.focus.focus(cx);
        self.lookup_fields(true, cx);
    }

    fn lookup_fields(&mut self, requested: bool, cx: &mut Cx<Self>) {
        let Some(field) = self.tab().login.field.as_ref() else { return };
        let url = field.origin.clone();
        let purpose = field.purpose;
        let phone = if purpose == CODE { codes::Waiting::listen(field, clean_title(&self.tab().label()), cx) } else { None };
        let list = &mut self.tab_mut().login.suggestions;
        *list = Suggestions { lookup: next_id(), requested, phone, ..Default::default() };
        if purpose != NEW_PASSWORD && (purpose != CODE || self.tab().login.field.as_ref().is_some_and(Field::allows_totp)) {
            let request = if purpose == CARD { Request::Cards { url } } else { Request::Logins { url } };
            self.query_passwords(Task::List, request, cx);
        }
        self.show_suggestions(cx);
    }

    fn request_field(&mut self, task: Task, operation: impl FnOnce(Client) -> Reply + Send + 'static, cx: &mut Cx<Self>) {
        let client = Client::default();
        let id = next_id();
        self.tab_mut().login.suggestions.pending = Some(Pending { id, task, client: client.clone(), returned: None });
        cx.work(move || operation(client), move |reply| Msg::Passwords(id, reply));
    }

    fn query_passwords(&mut self, task: Task, request: Request, cx: &mut Cx<Self>) {
        self.request_field(
            task,
            move |client| {
                // A field taking focus never starts or unlocks Passwords.
                let mut result = if matches!(task, Task::Unlock) { client.ask(&request) } else { client.call(&request) };
                if let (Task::Fill(..), Ok(Response::Code { seconds, .. })) = (task, &result)
                    && *seconds < 5
                {
                    let ticks = seconds * 10 + 2;
                    drop(result);
                    for _ in 0..ticks {
                        if client.cancelled() {
                            return Reply::Unavailable;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    result = client.call(&request);
                }
                match result {
                    Ok(response) => Reply::Account(Box::new(response)),
                    Err(CallError::NotRunning) => Reply::Account(Box::new(Response::Locked)),
                    _ => Reply::Unavailable,
                }
            },
            cx,
        );
    }

    fn choose_account(&mut self, choice: Choice, automatic: bool, cx: &mut Cx<Self>) {
        if !self.field_ready(cx) {
            return;
        }
        let Some(field) = self.tab().login.field.clone() else { return };
        let url = field.origin.clone();
        self.close_suggestions(cx);
        self.tab_mut().login.suggestions.dismissed = false;
        let pending = &mut self.tab_mut().login.suggestions.pending;
        if pending.as_ref().is_some_and(|p| matches!(p.task, Task::Fill(..) | Task::Unlock)) {
            return;
        }
        *pending = None;
        match choice {
            Choice::Login(index, part) => {
                let Some(login) = self.tab().login.suggestions.accounts.get(index) else { return };
                let vault = login.vault.clone();
                let id = login.id.clone();
                let op = if part == Part::Autofill && !field.info.combined {
                    match field.purpose {
                        USERNAME | UNLABELLED => Part::Username,
                        PASSWORD => Part::Password,
                        CODE => Part::Code,
                        _ => return,
                    }
                } else {
                    part
                };
                let request = match op {
                    Part::Username if field.info.combined || matches!(field.purpose, USERNAME | UNLABELLED) => {
                        let username = Zeroizing::new(login.username.clone());
                        return self.send_login(index, Part::Username, &username, "", automatic, cx);
                    }
                    Part::Password if field.purpose == PASSWORD || field.info.combined => Request::Fill { url, vault, id },
                    Part::Autofill if field.info.combined => Request::Fill { url, vault, id },
                    Part::Code if login.otp && field.allows_totp() => Request::Code { url, vault, id },
                    _ => return,
                };
                self.query_passwords(Task::Fill(Choice::Login(index, op), automatic), request, cx);
            }
            Choice::Card(index) if field.purpose == CARD => {
                let Some(card) = self.tab().login.suggestions.cards.get(index) else { return };
                let request = Request::FillCard { url, vault: card.vault.clone(), id: card.id.clone() };
                self.query_passwords(Task::Fill(choice, false), request, cx);
            }
            Choice::Generate if field.purpose == NEW_PASSWORD => {
                if let Some((_, value)) = self.tab().login.generated.as_ref() {
                    return self.deliver_fill(NEW_PASSWORD, value.clone(), false, Receipt::Other, cx);
                }
                self.request_field(
                    Task::Fill(choice, false),
                    move |_| {
                        let recipe = onepassword::PasswordRecipe::Random { length: 24, include_symbols: true, include_digits: true };
                        match onepassword::generate::password(recipe) {
                            Ok(password) => Reply::Generated(Zeroizing::new(password)),
                            Err(_) => Reply::Unavailable,
                        }
                    },
                    cx,
                );
            }
            Choice::Message(id) if field.purpose == CODE => {
                if let Some((code, reply)) = self.take_message_code(id) {
                    self.deliver_fill(CODE, code, true, Receipt::Message(reply), cx);
                }
            }
            Choice::Unlock => self.query_passwords(Task::Unlock, Request::Unlock, cx),
            Choice::Open => {
                cx.work(
                    || olo_xdg::find_program("olo-passwords").is_some_and(|p| olo_xdg::open::spawn(&[p.into_os_string()]).is_ok()),
                    |ok| if ok { Msg::OpenedPasswords } else { Msg::StoreError(tr("Couldn’t open Passwords.").into()) },
                );
                return;
            }
            Choice::Retry => return self.lookup_fields(true, cx),
            Choice::Passkey(index) => return self.use_suggested_passkey(index, cx),
            _ => return,
        }
        self.show_suggestions(cx);
    }

    fn send_login(&mut self, index: usize, part: Part, user: &str, password: &str, automatic: bool, cx: &mut Cx<Self>) {
        let Some(field) = self.tab().login.field.clone() else { return };
        let Some(login) = self.tab().login.suggestions.accounts.get(index) else { return };
        if user != login.username || user.len() > 512 || password.len() > 4096 {
            return;
        }
        let (purpose, value) = if field.info.combined {
            #[derive(Serialize)]
            struct Pair<'a> {
                username: &'a str,
                password: &'a str,
            }
            let username = if part == Part::Password { "" } else { user };
            let pair = Pair { username, password };
            let Ok(json) = serde_json::to_string(&pair) else { return };
            (COMBINED, Zeroizing::new(json))
        } else if part == Part::Username {
            (USERNAME, Zeroizing::new(user.into()))
        } else {
            (PASSWORD, Zeroizing::new(password.into()))
        };
        if value.is_empty() {
            return;
        }
        let now = Instant::now();
        let at = if automatic {
            let Some(picked) = self.tab().login.picked.as_ref().filter(|p| p.valid(&field.origin, now) && p.account.matches(login)) else { return };
            picked.at
        } else {
            now
        };
        let next = if !field.info.main {
            None
        } else if part == Part::Username {
            Some(Part::Password)
        } else if login.otp {
            Some(Part::Code)
        } else {
            None
        };
        let picked = Picked { origin: field.origin, account: login.into(), username: Zeroizing::new(user.into()), at, next, generation: self.tab().generation };
        self.deliver_fill(purpose, value, automatic, Receipt::Login(picked), cx);
    }

    fn deliver_fill(&mut self, purpose: u8, value: Zeroizing<String>, require_empty: bool, receipt: Receipt, cx: &mut Cx<Self>) {
        if !self.can_fill(false) || value.is_empty() || value.len() > 16384 || agent::invoking() || !cx.is_window_active() || !self.page.focus.is_focused(cx) {
            return;
        }
        let Some(field) = self.tab_mut().login.field.take() else { return };
        let ticket = field.ticket;
        self.close_suggestions(cx);
        self.cancel_conditional(cx);
        let tab = self.tab().id;
        let expiry = cx.after_do(Duration::from_secs(3), move |v, cx| {
            if v.tab().id == tab {
                v.filled_field(ticket, false, cx);
            }
        });
        let state = &mut self.tab_mut().login;
        state.forget_field();
        state.picked = None;
        state.applying = Some(Applying { field, receipt, expiry });
        self.action(Action::FillField { ticket, purpose, require_empty, value }, cx);
        self.sync_protection(cx);
        cx.invalidate();
    }

    // Navigation, blur and replacement of a sibling can all race a fill.
    // Wait for WebContent to confirm it before authorizing a second step.
    pub fn filled_field(&mut self, ticket: u64, accepted: bool, cx: &mut Cx<Self>) {
        if self.tab().login.applying.as_ref().is_none_or(|applying| applying.field.ticket != ticket) {
            return;
        }
        let Applying { field, receipt, expiry } = self.tab_mut().login.applying.take().unwrap();
        cx.cancel(expiry);
        if !accepted || !cx.is_window_active() || !self.page.focus.is_focused(cx) || !self.showing_page() || self.tab().origin() != field.origin {
            self.sync_protection(cx);
            return;
        }
        match receipt {
            Receipt::Login(picked) => {
                if field.purpose == UNLABELLED
                    && let Some(store) = &self.profile.store
                {
                    store.edit(Edit::LearnUsername { origin: field.origin.clone(), digest: field.digest });
                }
                self.profile.recent.remember(&field.origin, picked.account.clone());
                let started = picked.at;
                let tab = self.tab().id;
                self.tab_mut().login.picked = Some(picked);
                cx.after_do(SIGN_IN_WINDOW.saturating_sub(started.elapsed()), move |v, _| {
                    if let Some(tab) = v.tabs.iter_mut().find(|t| t.id == tab)
                        && tab.login.picked.as_ref().is_some_and(|p| p.at == started)
                    {
                        tab.login.picked = None;
                    }
                });
            }
            Receipt::Code(account) => self.profile.recent.remember(&field.origin, account),
            Receipt::Message(reply) => reply.filled(),
            Receipt::Card(value) => {
                // The selected field and its form must have accepted the
                // fill before the other parts of the checkout can proceed.
                self.action(Action::FillField { ticket, purpose: CARD_FRAMES, require_empty: true, value }, cx);
            }
            Receipt::Other => {}
        }
        self.sync_protection(cx);
        cx.invalidate();
    }

    pub fn password_reply(&mut self, id: u64, reply: Reply, cx: &mut Cx<Self>) {
        let state = &mut self.tab_mut().login.suggestions;
        let Some(pending) = state.pending.as_mut().filter(|p| p.id == id) else { return };
        if matches!(pending.task, Task::Unlock) && !cx.is_window_active() {
            pending.returned = Some(reply);
            return;
        }
        let task = pending.task;
        state.pending = None;
        if !self.can_fill(false) || !cx.is_window_active() || !self.page.focus.is_focused(cx) || agent::invoking() || (matches!(task, Task::Unlock) && !self.field_ready(cx)) {
            return;
        }
        let Some(field) = self.tab().login.field.clone() else { return };
        let recent = self.profile.recent.chosen(&field.origin);
        let mut response = match reply {
            Reply::Generated(value) if matches!(task, Task::Fill(Choice::Generate, false)) && field.purpose == NEW_PASSWORD => {
                let tab = self.tab().id;
                self.tab_mut().login.generated = Some((id, value.clone()));
                cx.after_do(Duration::from_secs(120), move |v, _| {
                    if let Some(tab) = v.tabs.iter_mut().find(|t| t.id == tab)
                        && tab.login.generated.as_ref().is_some_and(|(request, _)| *request == id)
                    {
                        tab.login.generated = None;
                    }
                });
                return self.deliver_fill(NEW_PASSWORD, value, false, Receipt::Other, cx);
            }
            Reply::Account(response) => response,
            _ => {
                self.tab_mut().login.suggestions.failed = true;
                return self.show_suggestions(cx);
            }
        };
        match (task, response.as_mut()) {
            (Task::List, Response::Logins { logins }) if field.purpose != CARD => {
                logins.retain(|a| match field.purpose {
                    CODE => a.otp,
                    USERNAME | UNLABELLED => !a.username.is_empty(),
                    _ => true,
                });
                logins.sort_by_key(|a| (!field.shown(&a.username), !recent.as_ref().is_some_and(|who| who.matches(a))));
                let list = &mut self.tab_mut().login.suggestions;
                list.accounts = std::mem::take(logins);
                if !list.requested && !list.dismissed {
                    let state = &self.tab().login;
                    let next = state.picked.as_ref().and_then(|p| p.continuation(&field, self.tab().generation, &state.suggestions.accounts, Instant::now()));
                    // One chance for the expected step. An edit, blur or
                    // failed request cannot silently retry in another form.
                    if let Some(p) = &mut self.tab_mut().login.picked {
                        p.next = None;
                    }
                    if let Some(choice) = next {
                        return self.choose_account(choice, true, cx);
                    }
                    if let Some(index) = self.tab().login.preferred_code(&field, recent.as_ref()) {
                        let account = &self.tab().login.suggestions.accounts[index];
                        let request = Request::Code { url: field.origin.clone(), vault: account.vault.clone(), id: account.id.clone() };
                        self.query_passwords(Task::CodeOffer(index), request, cx);
                    }
                }
            }
            (Task::List, Response::Cards { cards }) if field.purpose == CARD => self.tab_mut().login.suggestions.cards = std::mem::take(cards),
            (Task::CodeOffer(index), Response::Code { code, .. }) if field.allows_totp() && !code.is_empty() => {
                // Keep the item, never the code. Request the current value
                // from Passwords again when the user chooses this row.
                self.tab_mut().login.suggestions.code = Some(index);
            }
            (Task::Fill(Choice::Login(index, part @ (Part::Password | Part::Autofill)), auto), Response::Credentials { username, password, .. }) if !password.is_empty() => {
                return self.send_login(index, part, username, password, auto, cx);
            }
            (Task::Fill(Choice::Login(index, Part::Code), auto), Response::Code { code, seconds }) if field.allows_totp() && *seconds >= 1 && !code.is_empty() && code.len() <= 12 => {
                let Some(login) = self.tab().login.suggestions.accounts.get(index) else { return };
                if auto && !self.tab().login.picked.as_ref().is_some_and(|p| p.valid(&field.origin, Instant::now()) && p.account.matches(login)) {
                    return;
                }
                return self.deliver_fill(CODE, Zeroizing::new(std::mem::take(code)), true, Receipt::Code(login.into()), cx);
            }
            (Task::Fill(Choice::Card(index), false), Response::CardDetails { number, cardholder, expiry_month, expiry_year, code, brand }) if field.purpose == CARD => {
                let Some(card) = self.tab().login.suggestions.cards.get(index) else { return };
                if number.len() < 12 || number.len() > 19 || !number.bytes().all(|b| b.is_ascii_digit()) || !number.ends_with(&card.last4) {
                    return;
                }
                #[derive(Serialize)]
                struct Details<'a> {
                    number: &'a str,
                    name: &'a str,
                    given: &'a str,
                    family: &'a str,
                    month: &'a str,
                    year: &'a str,
                    csc: &'a str,
                    brand: &'a str,
                }
                let (given, family) = cardholder.trim().split_once(' ').unwrap_or((cardholder.trim(), ""));
                let card = Details { number, name: cardholder, given, family, month: expiry_month, year: expiry_year, csc: code, brand };
                if let Ok(value) = serde_json::to_string(&card) {
                    let value = Zeroizing::new(value);
                    let receipt = if field.info.card_frames { Receipt::Card(value.clone()) } else { Receipt::Other };
                    return self.deliver_fill(CARD, value, false, receipt, cx);
                }
            }
            (Task::Unlock, Response::Unlocked) => return self.lookup_fields(true, cx),
            (_, Response::Locked) => self.tab_mut().login.suggestions.locked = true,
            (_, Response::NotSetUp) => self.tab_mut().login.suggestions.requested = true,
            (_, Response::Declined) => return self.dismiss_suggestions(cx),
            (Task::CodeOffer(_), _) => {}
            _ => self.tab_mut().login.suggestions.failed = true,
        }
        self.show_suggestions(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Drive the same clock and engine fields used when Passwords answers.
    // Finishing the password step must not restart the three minutes.
    #[test]
    fn a_split_login_expires_from_the_account_choice_and_only_follows_that_account() {
        let origin = "https://observatory.example";
        let at = Instant::now();
        let login = Login { id: "day".into(), vault: "local".into(), username: "day".into(), title: "Day shift".into(), otp: true };
        let mut choice = Picked { origin: origin.into(), account: (&login).into(), username: Zeroizing::new(login.username.clone()), at, next: Some(Part::Password), generation: 10 };
        let field = |role| Field::new(7, origin.into(), role, r#"{"key":"step","width":220,"height":30,"main":true,"empty":true,"shown":["Day"]}"#.into()).unwrap();
        let before = at + Duration::from_millis(179_999);
        let accounts = [login];
        let password = field(PASSWORD);
        assert!(matches!(choice.continuation(&password, 11, &accounts, before), Some(Choice::Login(0, Part::Password))));
        assert!(choice.continuation(&password, 12, &accounts, before).is_none());
        choice.next = Some(Part::Code);
        choice.generation = 11;
        let code = field(CODE);
        let continuation = |f: &Field, now| choice.continuation(f, 12, &accounts, now);
        assert!(matches!(continuation(&code, before), Some(Choice::Login(0, Part::Code))));
        assert!(continuation(&code, at + Duration::from_secs(180)).is_none());
        for change in 0..6 {
            let mut another = code.clone();
            match change {
                0 => another.origin = "https://elsewhere.example".into(),
                1 => another.info.shown = vec!["Night".into()],
                2 => another.info.main = false,
                3 => another.info.empty = false,
                4 => another.info.sms = true,
                _ => another.info.mail = true,
            }
            assert!(continuation(&another, before).is_none());
        }
    }
}
