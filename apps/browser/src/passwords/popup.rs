//! Suggestions use a non-grabbing tip. The field keeps receiving typing.
//! The tip holds labels and indexes only. Its owner resolves a click
//! against the same field and the same set of choices it opened with.

use super::{Browser, CARD, CODE, Choice, Field, LoginState, Msg, NEW_PASSWORD, PASSWORD, Part, Task, UNLABELLED, USERNAME, next_id};
use olo_keychain::{Card, Login};
use olo_kit::{
    Bounds, Cx, Element, InteractiveElement as _, KeyDownEvent, LocalWindow, Menu, Messenger, ParentElement as _, Pixels, Styled as _, TipPlace, View, WindowKind, WindowSpec, agent, div,
    metrics as m, px, style, theme, widgets::StringView, words::tr,
};
use std::time::Instant;

pub(super) fn masked_name(name: &str) -> String {
    let name = name.trim();
    let (local, domain) = name.split_once('@').unwrap_or((name, ""));
    let first = local.chars().next().filter(|c| c.is_alphanumeric()).map(String::from).unwrap_or_default();
    let last = local.chars().nth(3).and_then(|_| local.chars().next_back()).filter(|c| c.is_alphanumeric()).map(String::from).unwrap_or_default();
    let mut visible = format!("{first}•••{last}");
    if !domain.is_empty() && domain.len() < 128 && domain.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '-') {
        visible.push('@');
        visible.push_str(domain);
    }
    visible
}

fn login_label(login: &Login) -> String {
    if login.username.is_empty() {
        return tr("Saved password").into();
    }
    masked_name(&login.username)
}

fn card_label(card: &Card) -> String {
    // A custom title can itself contain a full number. Keep the suffix
    // supplied by Passwords visible even with a long title.
    let mut title = [card.title.as_str(), card.brand.as_str()]
        .into_iter()
        .map(crate::session::clean_title)
        .find(|s| !s.is_empty() && s.chars().count() <= 28 && !s.chars().any(char::is_numeric))
        .unwrap_or_else(|| tr("Card").into());
    if card.last4.len() == 4 && card.last4.bytes().all(|c| c.is_ascii_digit()) {
        title.push_str(" •••• ");
        title.push_str(&card.last4);
    }
    title
}

fn card_menu_label(card: &Card) -> String {
    let mut label = card_label(card);
    if let Some((month, year)) = card.expiry.split_once('/')
        && month.len() == 2
        && year.len() == 4
        && month.parse::<u8>().is_ok_and(|m| (1..=12).contains(&m))
        && year.bytes().all(|c| c.is_ascii_digit())
    {
        label.push_str("  ");
        label.push_str(&card.expiry);
    }
    label
}

struct Row {
    label: String,
    action: Choice,
    detail: &'static str,
}

const MAX_ROWS: usize = 5;
const PAD: f32 = m::TIGHT;
const HEADING: f32 = m::LABEL_ROW + 2. * PAD;
const HEIGHT: f32 = m::LIST_ROW + 2. * PAD;

struct Picker {
    owner: Messenger<Msg>,
    token: u64,
    host: String,
    rows: Vec<Row>,
    highlighted: Option<usize>,
    hover: Option<usize>,
}

impl View for Picker {
    type Message = ();
    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        agent::protect(cx, true);
        let p = theme::palette();
        let edge = px(style::line_pixels(cx.scale_factor()) / cx.scale_factor());
        let heading = div()
            .flex()
            .flex_shrink_0()
            .h(px(HEADING))
            .items_center()
            .gap(px(m::SPACING))
            .px(px(m::SPACING))
            .child(olo_kit::canvas(|g, r| crate::ui::mark(g, style::snap_centred(g, r.center(), 16., 16.), "passwords", false)).w(px(16.)).h(px(16.)).flex_shrink_0())
            .child(StringView::new("Passwords").bold(true))
            .child(div().flex_1().min_w_0().child(StringView::new(self.host.clone()).cut(true).small(true).beside(style::PLAIN_SIZE).right(true).dim(true)));
        let mut body = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(style::c(p.menu_background))
            .border(edge)
            .border_color(style::c(p.frame_focused[0]))
            .child(heading)
            .child(div().h(edge).flex_shrink_0().bg(style::shade(&p, p.menu_background, 1.26)));
        let token = self.token;
        for (index, row) in self.rows.iter().enumerate() {
            let selected = self.hover.or(self.highlighted) == Some(index);
            let ink = style::c(if selected { p.menu_selected_item_text } else { p.menu_item_text });
            let line = div()
                .id(format!("suggestion-{index}"))
                .h(px(HEIGHT))
                .flex_shrink_0()
                .flex()
                .items_center()
                .px(px(m::SPACING))
                .gap(px(m::SPACING))
                .agent("MenuItem", row.label.clone())
                .agent_clickable(true)
                .on_hover(cx.listener(move |v, on: &bool, cx| {
                    if *on {
                        v.hover = Some(index);
                    } else if v.hover == Some(index) {
                        v.hover = None;
                    }
                    cx.invalidate();
                }))
                .on_click(cx.listener(move |v, _, _| {
                    if !agent::invoking() {
                        v.owner.send(Msg::PickLogin(token, index));
                    }
                }))
                .child(div().flex_1().min_w_0().child(StringView::new(row.label.clone()).color(ink).cut(true)));
            let line = if row.detail.is_empty() { line } else { line.child(StringView::new(row.detail).color(ink).dim(!selected).small(true).beside(style::PLAIN_SIZE)) };
            body = body.child(if selected { line.bg(style::c(p.menu_selected_background)) } else { line });
        }
        body
    }
}

pub struct Popup {
    token: u64,
    ticket: u64,
    anchor: Bounds<Pixels>,
    window: LocalWindow<Picker>,
    actions: Vec<Choice>,
    selected: Option<usize>,
}

// A context menu temporarily owns the keyboard. A choice takes effect
// only when the page regains it, with the same ticket and lookup.
pub(super) struct MenuVisit {
    id: u64,
    closed: bool,
    choice: Option<(Choice, Option<u64>)>,
}

impl LoginState {
    pub fn menu_opened(&mut self) -> u64 {
        let id = next_id();
        self.suggestions.dismissed = true;
        self.suggestions.menu = Some(MenuVisit { id, closed: false, choice: None });
        id
    }
    pub fn in_field_menu(&self) -> bool {
        self.suggestions.menu.as_ref().is_some_and(|m| !m.closed)
    }
    fn rows(&self, field: &Field) -> Vec<Row> {
        let list = &self.suggestions;
        let mut rows = vec![];
        let mut add = |label: String, action, detail| rows.push(Row { label, action, detail });
        if let Some((id, label)) = list.phone.as_ref().and_then(|w| w.label()) {
            add(label.into(), Choice::Message(id), "");
        }
        if field.passkeys() {
            for (i, p) in self.passkeys().iter().take(2).enumerate() {
                add(masked_name(&p.user_name), Choice::Passkey(i), tr("Sign In with Passkey"));
            }
        }
        if list.failed {
            add(tr("Try Again").into(), Choice::Retry, tr("Passwords didn’t respond."));
        } else if list.locked {
            if list.requested || field.purpose != CODE {
                add(tr("Unlock Passwords…").into(), Choice::Unlock, "");
            }
        } else if field.purpose == NEW_PASSWORD {
            add(tr("Use Strong Password").into(), Choice::Generate, tr("24 characters"));
        } else if field.purpose == CARD {
            for (i, c) in list.cards.iter().take(MAX_ROWS + 1).enumerate() {
                add(card_label(c), Choice::Card(i), tr("Autofill Card"));
            }
        } else {
            for (i, account) in list.accounts.iter().enumerate() {
                if field.purpose == CODE && !list.requested && list.code != Some(i) {
                    continue;
                }
                let detail = match field.purpose {
                    CODE => tr("One-Time Code"),
                    _ if field.info.combined => tr("Autofill"),
                    PASSWORD => tr("Password"),
                    _ => tr("Username"),
                };
                add(login_label(account), Choice::Login(i, Part::Autofill), detail);
                if i >= MAX_ROWS {
                    break;
                }
            }
        }
        if list.requested && rows.is_empty() && list.pending.is_none() {
            rows.push(Row { label: tr("Open Passwords").into(), action: Choice::Open, detail: "" });
        }
        if rows.len() > MAX_ROWS {
            rows.truncate(MAX_ROWS - 1);
            rows.push(Row { label: if field.purpose == CARD { tr("More Cards…") } else { tr("More Accounts…") }.into(), action: Choice::More, detail: "" });
        }
        rows
    }
}

impl Browser {
    pub fn close_suggestions(&mut self, cx: &mut Cx<Self>) {
        if let Some(popup) = self.credentials.take() {
            popup.window.close(cx);
            self.sync_protection(cx);
        }
    }

    pub fn end_passwords(&mut self, cx: &mut Cx<Self>) {
        self.close_suggestions(cx);
        self.cancel_conditional(cx);
        self.tab_mut().login.leave(cx);
    }

    pub fn blur_passwords(&mut self, cx: &mut Cx<Self>) {
        self.close_suggestions(cx);
        if !self.tab().login.confirming_passkey() {
            self.cancel_conditional(cx);
        }
        let state = &mut self.tab_mut().login;
        if !state.waiting_for_unlock() {
            state.clear_offer(cx);
        }
        state.picked = None;
        state.stop_fill(cx);
        // Only the user's Unlock or Sign In choice can move focus to
        // Passwords. A new field or document still drops the request.
        if state.authorizing_field() {
            state.suggestions.phone = None;
        } else {
            state.forget_field();
        }
    }

    pub fn dismiss_suggestions(&mut self, cx: &mut Cx<Self>) {
        self.close_suggestions(cx);
        let login = &mut self.tab_mut().login;
        if let Some(phone) = &mut login.suggestions.phone {
            phone.dismiss();
        }
        login.suggestions.phone = None;
        login.suggestions.dismissed = true;
        login.suggestions.pending = None;
    }

    pub fn check_suggestions(&mut self, cx: &mut Cx<Self>) {
        if let Some(popup) = &self.credentials
            && (!self.can_fill(false)
                || !cx.is_window_active()
                || !self.page.focus.is_focused(cx)
                || self.tab().login.field.as_ref().is_none_or(|f| f.ticket != popup.ticket || f.anchor(self) != Some(popup.anchor))
                || !popup.window.is_open(cx))
        {
            self.dismiss_suggestions(cx);
        }
    }

    pub fn show_suggestions(&mut self, cx: &mut Cx<Self>) {
        self.close_suggestions(cx);
        if !cx.is_window_active() || !self.can_fill(false) || !self.page.focus.is_focused(cx) || agent::invoking() {
            return;
        }
        let login = &self.tab().login;
        let Some(field) = &login.field else { return };
        let list = &login.suggestions;
        if list.dismissed || list.pending.as_ref().is_some_and(|p| matches!(p.task, Task::Unlock | Task::Fill(..))) {
            return;
        }
        let Some(anchor) = field.anchor(self) else { return };
        let ticket = field.ticket;
        let rows = login.rows(field);
        if rows.is_empty() {
            return;
        }
        let width = f32::from(anchor.size.width).clamp(300., 440.);
        let height = HEADING + HEIGHT * rows.len() as f32 + 3.;
        let host = url::Url::parse(&field.origin).ok().and_then(|url| url.host_str().map(String::from)).unwrap_or_default();
        let spec =
            WindowSpec { kind: WindowKind::Tip { parent: cx.window_id(), anchor, place: TipPlace::Below, takes_pointer: true }, focus: false, ..WindowSpec::new(tr("Passwords"), width, height) };
        let token = next_id();
        let owner = cx.messenger();
        let actions = rows.iter().map(|r| r.action).collect();
        if let Some(window) = cx.open_window_here(spec, move |_| Picker { owner, token, host, rows, highlighted: None, hover: None }) {
            self.credentials = Some(Popup { token, ticket, anchor, window, actions, selected: None });
            self.sync_protection(cx);
        }
    }

    pub fn pick_login(&mut self, token: u64, index: usize, cx: &mut Cx<Self>) {
        self.check_suggestions(cx);
        let Some(popup) = self.credentials.as_ref().filter(|p| p.token == token) else { return };
        let Some(&choice) = popup.actions.get(index) else { return };
        if choice == Choice::More {
            self.page_menu(true, false, None, None, vec![], cx);
        } else {
            self.choose_account(choice, false, cx);
        }
    }

    pub fn suggestion_key(&mut self, event: &KeyDownEvent, cx: &mut Cx<Self>) -> bool {
        let Some(popup) = &mut self.credentials else { return false };
        let k = &event.keystroke;
        if k.modifiers.alt || k.modifiers.platform || k.modifiers.control || k.modifiers.shift || self.page.composing() {
            return false;
        }
        match k.key.as_str() {
            "escape" => {
                let state = &mut self.tab_mut().login;
                if let Some(f) = &state.field
                    && f.allows_totp()
                {
                    state.code_dismissed = Some((f.origin.clone(), Instant::now()));
                }
                self.dismiss_suggestions(cx);
            }
            "up" | "down" => {
                let count = popup.actions.len();
                let selection = if k.key == "up" { (popup.selected.unwrap_or(0) + count - 1) % count } else { popup.selected.map_or(0, |i| (i + 1) % count) };
                popup.selected = Some(selection);
                popup.window.update(cx, |picker, cx| {
                    picker.highlighted = Some(selection);
                    picker.hover = None;
                    cx.invalidate();
                });
            }
            "enter" | "return" if popup.selected.is_some() => {
                let token = popup.token;
                let index = popup.selected.unwrap();
                if !event.is_held {
                    self.pick_login(token, index, cx);
                }
            }
            _ => {
                if k.key_char.is_some() || matches!(k.key.as_str(), "tab" | "backspace" | "delete" | "enter" | "return") {
                    self.dismiss_suggestions(cx);
                }
                return false;
            }
        }
        true
    }
}

// The menu is on the kit's own window. Bind its indexes to the list
// the user saw even when an answer is already on the way from Passwords.
pub struct FieldMenu {
    ticket: u64,
    lookup: u64,
    passkey: Option<u64>,
    actions: Vec<Choice>,
}

impl FieldMenu {
    fn command(&mut self, action: Choice) -> String {
        self.actions.push(action);
        format!("fill:{}", self.actions.len() - 1)
    }

    pub fn dispatch(&self, window: &mut Browser, index: &str, _cx: &mut Cx<Browser>) {
        let Some(&action) = index.parse::<usize>().ok().and_then(|i| self.actions.get(i)) else { return };
        let login = &window.tab().login;
        if login.field.as_ref().is_none_or(|f| f.ticket != self.ticket) || login.suggestions.lookup != self.lookup || matches!(action, Choice::Passkey(_)) && self.passkey != login.passkey_id() {
            return;
        }
        if !agent::invoking()
            && let Some(menu) = &mut window.tab_mut().login.suggestions.menu
        {
            menu.choice = Some((action, self.passkey));
        }
    }
}

impl Browser {
    pub fn field_menu_closed(&mut self, id: u64, cx: &mut Cx<Self>) {
        let Some(menu) = self.tab_mut().login.suggestions.menu.as_mut().filter(|m| m.id == id) else { return };
        menu.closed = true;
        if cx.is_window_active() {
            self.return_to_field(cx);
        } else {
            // Closing by clicking another window sends no second blur.
            cx.after_do(std::time::Duration::from_millis(200), move |v, cx| {
                if !cx.is_window_active() && v.tab().login.suggestions.menu.as_ref().is_some_and(|m| m.id == id) {
                    v.blur_passwords(cx);
                    v.action(olo_browser_engine::Action::Focus { focused: false }, cx);
                    v.sync_protection(cx);
                }
            });
        }
    }

    pub fn return_to_field(&mut self, cx: &mut Cx<Self>) {
        if self.tab().login.authorizing_field() {
            if !self.field_ready(cx) {
                self.cancel_conditional(cx);
                self.tab_mut().login.forget_field();
                return;
            }
            if let Some((id, reply)) = self.tab_mut().login.suggestions.pending.as_mut().and_then(|p| Some((p.id, p.returned.take()?))) {
                self.password_reply(id, reply, cx);
            }
            self.resume_passkey(cx);
        }
        let Some(menu) = self.tab_mut().login.suggestions.menu.take_if(|m| m.closed) else { return };
        if let Some((action, passkey)) = menu.choice
            && (!matches!(action, Choice::Passkey(_)) || self.tab().login.passkey_id() == passkey)
        {
            self.choose_account(action, false, cx);
        }
    }

    pub fn field_menu(&self, mut menu: Menu) -> (Menu, Option<FieldMenu>) {
        let login = &self.tab().login;
        let Some(field) = login.field.as_ref().filter(|_| self.can_fill(false)) else { return (menu, None) };
        let mut items = FieldMenu { ticket: field.ticket, lookup: login.suggestions.lookup, passkey: login.passkey_id(), actions: vec![] };
        let list = &login.suggestions;
        let mut choices = Menu::new("Passwords");

        if field.passkeys() {
            for (i, p) in login.passkeys().iter().take(32).enumerate() {
                let label = olo_kit::tr!("Sign In with Passkey ({})", masked_name(&p.user_name));
                let cmd = items.command(Choice::Passkey(i));
                if i == 0 {
                    menu = menu.item(label.clone(), cmd.clone());
                }
                choices = choices.item(label, cmd);
            }
        }
        if let Some((id, label)) = list.phone.as_ref().and_then(|w| w.label()) {
            choices = choices.item(label, items.command(Choice::Message(id)));
        }
        if field.purpose == NEW_PASSWORD {
            choices = choices.item("Use Strong Password", items.command(Choice::Generate));
        } else if field.purpose == CARD {
            for (i, card) in list.cards.iter().take(64).enumerate() {
                let title = card_label(card);
                let cmd = items.command(Choice::Card(i));
                if i == 0 {
                    menu = menu.item(olo_kit::tr!("Autofill Card ({})", title), cmd.clone());
                }
                choices = choices.item(card_menu_label(card), cmd);
            }
        } else {
            if !list.accounts.is_empty() {
                menu = menu.item("Autofill with Passwords", items.command(Choice::Login(0, Part::Autofill)));
            }
            for (i, account) in list.accounts.iter().take(64).enumerate() {
                let mut one = Menu::new(login_label(account))
                    .item("Autofill", items.command(Choice::Login(i, Part::Autofill)))
                    .item("Username", items.command(Choice::Login(i, Part::Username)))
                    .enabled(!account.username.is_empty() && (field.info.combined || matches!(field.purpose, USERNAME | UNLABELLED)))
                    .item("Password", items.command(Choice::Login(i, Part::Password)))
                    .enabled(field.info.combined || field.purpose == PASSWORD);
                if account.otp {
                    one = one.item("One-Time Code", items.command(Choice::Login(i, Part::Code))).enabled(field.allows_totp());
                }
                choices = choices.submenu(one);
            }
        }
        if list.locked {
            choices = choices.item("Unlock Passwords…", items.command(Choice::Unlock));
        } else if list.accounts.is_empty() && list.cards.is_empty() && field.purpose != NEW_PASSWORD && (field.purpose != CODE || field.allows_totp()) {
            choices = choices.item("Show Suggestions", items.command(Choice::Retry));
        }
        if !items.actions.is_empty() {
            choices = choices.separator();
        }
        choices = choices.item("Open Passwords", items.command(Choice::Open));
        (menu.submenu(choices).separator(), Some(items))
    }
}
