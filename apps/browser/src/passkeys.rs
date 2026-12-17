//! A WebAuthn request comes from the Hub after its document and RP checks.
//! Only the Passwords service can authorize use of a saved key. Browser
//! can also send the request back to Ladybird for a phone or a security key.

use crate::{
    Browser, Msg, next_id,
    passwords::{Client, Field},
    prompt::Question,
    session::clean_title,
};
use olo_browser_engine::{Action, Change};
use olo_keychain::{Passkey, Request, Response};
use olo_kit::{
    Bounds, Cx, Element, IntoElement as _, ParentElement as _, Styled as _, agent, div, metrics as m, point, px, rgb, size, style,
    widgets::{Button, MenuField, StringView, TextControl, button_row, heading},
    words::tr,
};
use serde::Deserialize;
use zeroize::Zeroizing;

#[derive(Deserialize)]
struct Ceremony {
    url: String,
    top: String,
    rp_id: String,
    ids: Vec<String>,
    external: bool,
    #[serde(default)]
    conditional: bool,
    #[serde(default)]
    space: u64,
    #[serde(default)]
    document: u64,
    #[serde(flatten)]
    operation: Operation,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Operation {
    Registration { rp_name: String, user_id: String, user_name: String, display_name: String },
    Assertion { client_data_hash: String },
}

impl Ceremony {
    fn request(&self, selected: Option<&Passkey>) -> Request {
        let url = self.url.clone();
        let rp_id = self.rp_id.clone();
        match &self.operation {
            Operation::Registration { rp_name, user_id, user_name, display_name } => {
                Request::PasskeyCreate { url, rp_id, rp_name: rp_name.clone(), user_id: user_id.clone(), user_name: user_name.clone(), display_name: display_name.clone(), exclude: self.ids.clone() }
            }
            Operation::Assertion { client_data_hash } => {
                Request::PasskeySign { url, rp_id, allow: self.ids.clone(), chosen: selected.map(|p| (p.vault.clone(), p.id.clone())), client_data_hash: client_data_hash.clone() }
            }
        }
    }

    fn eligible(&self, origin: &str) -> bool {
        !origin.is_empty()
            && self.top == origin
            && olo_keychain::rp_id_fits(&self.rp_id, &self.url)
            && self.ids.len() <= 128
            && self.url.len() <= 2048
            && match &self.operation {
                Operation::Registration { user_id, .. } => !self.conditional && !user_id.is_empty() && user_id.len() <= 86,
                Operation::Assertion { client_data_hash } => client_data_hash.len() == 43,
            }
    }
}

enum Kind {
    Passwords { ceremony: Box<Ceremony>, suggestions: Vec<Passkey>, field: Option<Field>, issue: Option<&'static str> },
    Choice { names: Vec<String>, kind: i32 },
    Key { create: bool, modules: Zeroizing<String>, phone: i32 },
    Pin { wrong: bool },
    Message(i32),
}

pub struct Sheet {
    answer: Option<u64>,
    origin: String,
    rp: String,
    kind: Kind,
    selected: usize,
    pending: Option<(u64, Client)>,
    returned: Option<Box<Response>>,
}

impl Drop for Sheet {
    fn drop(&mut self) {
        if let Some((_, client)) = &self.pending {
            client.cancel();
        }
    }
}

impl Sheet {
    fn request(answer: u64, rp: String, kind: Kind, origin: String) -> Self {
        Self { answer: Some(answer), origin, rp, kind, selected: 0, pending: None, returned: None }
    }

    fn native(answer: u64, ceremony: Ceremony, field: Option<Field>) -> Self {
        let origin = ceremony.top.clone();
        let rp = ceremony.rp_id.clone();
        let kind = Kind::Passwords { ceremony: Box::new(ceremony), suggestions: Vec::new(), field, issue: None };
        Self::request(answer, rp, kind, origin)
    }

    pub fn pin(&self) -> bool {
        matches!(self.kind, Kind::Pin { .. })
    }

    pub fn live(&self, v: &Browser) -> bool {
        if self.origin.is_empty() || self.origin != v.tab().origin() || !v.shown || v.profile.agent {
            return false;
        }
        match &self.kind {
            Kind::Passwords { ceremony, field, .. } => ceremony.eligible(&self.origin) && (!ceremony.conditional || field == &v.tab().login.field),
            _ => true,
        }
    }

    pub fn decline(&self) -> Option<(u64, Action)> {
        let answer = self.answer?;
        let action = match self.kind {
            Kind::Passwords { .. } => Action::Passwords { payload: Zeroizing::default() },
            Kind::Choice { .. } => Action::PasskeyChoice { index: None },
            Kind::Key { .. } => Action::Answer { accepted: false },
            Kind::Pin { .. } => Action::Pin { pin: None },
            Kind::Message(_) => return None,
        };
        Some((answer, action))
    }

    fn send(&mut self, request: Request, cx: &mut Cx<Browser>) {
        let client = Client::default();
        let id = next_id();
        self.pending = Some((id, client.clone()));
        cx.work(
            move || {
                let result = if matches!(request, Request::Passkeys { .. }) { client.call(&request) } else { client.ask(&request) };
                result.ok().map(Box::new)
            },
            move |result| Msg::Passkey(id, result),
        );
        cx.invalidate();
    }

    fn detail(&self) -> String {
        if self.pending.is_some() {
            return tr("Waiting for Passwords…").into();
        }
        match &self.kind {
            Kind::Passwords { ceremony, issue, .. } => {
                if let Some(message) = issue {
                    return (*message).into();
                }
                return match &ceremony.operation {
                    Operation::Registration { user_name, .. } => olo_kit::tr!("Create a passkey for “{}”?", clean_title(user_name)),
                    Operation::Assertion { .. } => tr("Choose a passkey in Passwords to sign in.").into(),
                };
            }
            Kind::Choice { names, kind } => match kind {
                _ if names.is_empty() => tr("No matching passkey was found."),
                0..=2 => tr("Choose the account you want to use."),
                _ => tr("Choose how to use a passkey."),
            },
            Kind::Pin { wrong: true } => tr("The security key rejected that PIN. Try again."),
            Kind::Pin { wrong: false } => tr("Enter the PIN for your security key."),
            Kind::Key { create, modules, phone } => match phone {
                1 => tr("Turn on Bluetooth to use a phone, or touch your security key."),
                2 | 3 => tr("Bluetooth is unavailable. Connect and touch your security key."),
                4 => tr("Connecting to your phone…"),
                5 => tr("Finish on your phone."),
                _ if !modules.is_empty() => tr("Scan the code with your phone or touch your security key."),
                _ if *create => tr("Connect and touch a security key to create the passkey."),
                _ => tr("Connect and touch your security key to sign in."),
            },
            Kind::Message(message) => match message {
                0 => tr("The security key has no passkey for this site."),
                1 => tr("This security key already has a passkey for this account."),
                2 => tr("The security key has blocked PIN entry."),
                4 => tr("The phone has no passkey for this site."),
                5 => tr("The phone already has a passkey for this account."),
                6 => tr("This phone cannot complete the request."),
                _ => tr("This security key cannot complete the request."),
            },
        }
        .into()
    }

    pub fn sites(&self) -> Vec<StringView> {
        let mut sites = vec![StringView::new(self.rp.clone()).bold(true)];
        if let Kind::Passwords { ceremony, .. } = &self.kind {
            sites.push(StringView::new(ceremony.url.clone()));
            if ceremony.url != self.origin {
                sites.push(StringView::new(olo_kit::tr!("Embedded in {}", self.origin)));
            }
        }
        sites
    }

    pub fn code_size(&self, small: bool) -> f32 {
        match &self.kind {
            Kind::Key { modules, phone: 0, .. } if !modules.is_empty() => {
                if small {
                    128.
                } else {
                    202.
                }
            }
            _ => 0.,
        }
    }

    pub fn body(&self, browser: &Browser, cx: &Cx<Browser>, sites: Vec<StringView>) -> Element {
        let small = f32::from(cx.viewport_size().height) < 450.;
        let mut body = div().w_full().max_w(px(494.)).flex().flex_col().gap(px(if small { m::TIGHT } else { m::SPACING })).p(px(m::TIGHT)).child(heading(tr("Passkey"))).children(sites);
        body = body.child(StringView::new(self.detail()).wrap(true).lines(2));
        let accounts: Vec<_> = match &self.kind {
            Kind::Choice { names, .. } => names.iter().map(|n| clean_title(n).into()).collect(),
            _ => Vec::new(),
        };
        if !accounts.is_empty() {
            body = body.child(MenuField::new("passkeys", accounts, self.selected).label("Account").label_shown_open().enabled(self.pending.is_none()).on_change(cx.listener(|v, i: &usize, cx| {
                if let Some(sheet) = v.passkey_mut()
                    && sheet.pending.is_none()
                {
                    sheet.selected = *i;
                    cx.invalidate();
                }
            })));
        }
        if self.pin() {
            body = body.child(TextControl::new(cx, &browser.response).label("PIN"));
        }
        if let Kind::Key { modules, phone: 0, .. } = &self.kind
            && let Some(side) = (21..=177).step_by(4).find(|n| n * n == modules.len())
        {
            let modules = modules.clone();
            let qr = cx.canvas(move |_, g, area| {
                // Snap the module grid to the device and keep four white
                // modules around the code, including in Dark and Night.
                let scale = g.scale_factor();
                let pitch = (f32::from(area.size.width) * scale / (side + 8) as f32).floor().max(1.);
                let width = pitch * (side + 8) as f32;
                let centre = area.center();
                let x = (f32::from(centre.x) * scale - width / 2.).round();
                let y = (f32::from(centre.y) * scale - width / 2.).round();
                let rect = |i: usize, j: usize, w: f32| Bounds::new(point(px((x + pitch * i as f32) / scale), px((y + pitch * j as f32) / scale)), size(px(w / scale), px(w / scale)));
                style::fill_rect(g, rect(0, 0, width), rgb(0xffffff).into());
                for (index, bit) in modules.bytes().enumerate() {
                    if bit == b'1' {
                        style::fill_rect(g, rect(4 + index % side, 4 + index / side, pitch), rgb(0).into());
                    }
                }
            });
            let width = self.code_size(small);
            body = body.child(div().flex().justify_center().child(div().w(px(width)).h(px(width)).child(qr)));
        }
        let mut row = button_row().flex_wrap().child(Button::new(if matches!(self.kind, Kind::Message(_)) { "OK" } else { "Cancel" }).on_click(cx.listener(|v, _, cx| v.dismiss_prompt(cx))));
        if let Kind::Passwords { ceremony, .. } = &self.kind
            && ceremony.external
            && self.pending.is_none()
        {
            row = row.child(Button::new("Other Device…").on_click(cx.listener(|v, _, cx| v.passkey_external(cx))));
        }
        let action = match &self.kind {
            Kind::Passwords { ceremony, .. } => Some(if matches!(ceremony.operation, Operation::Registration { .. }) { tr("Create Passkey") } else { tr("Sign In") }),
            Kind::Pin { .. } => Some(tr("Continue")),
            Kind::Choice { names, .. } if !names.is_empty() => Some(tr("Continue")),
            _ => None,
        };
        if let Some(label) = action {
            row = row.child(Button::new(label).enabled(self.pending.is_none()).on_click(cx.listener(|v, _, cx| v.accept(cx))));
        }
        div().size_full().flex().items_center().justify_center().p(px(m::TIGHT)).child(body.child(row.into_element()))
    }
}

impl crate::passwords::LoginState {
    pub fn passkeys(&self) -> &[Passkey] {
        if let Some(sheet) = &self.conditional
            && sheet.pending.is_none()
            && let Kind::Passwords { field: Some(field), suggestions, .. } = &sheet.kind
            && Some(field) == self.field.as_ref()
        {
            return suggestions;
        }
        &[]
    }

    pub fn confirming_passkey(&self) -> bool {
        self.conditional.as_ref().is_some_and(|sheet| sheet.pending.is_some() && matches!(&sheet.kind, Kind::Passwords { field: Some(_), suggestions, .. } if !suggestions.is_empty()))
    }

    pub fn passkey_id(&self) -> Option<u64> {
        self.conditional.as_ref()?.answer
    }
}

impl Browser {
    pub fn passkey_field_changed(&mut self, next: Option<&Field>, cx: &mut Cx<Self>) {
        let Some(sheet) = self.tab_mut().login.conditional.as_mut() else {
            return;
        };
        if let Kind::Passwords { ceremony, field, .. } = &mut sheet.kind
            && let Some(target) = next
            && target.matches_passkey(&ceremony.url, ceremony.space, ceremony.document)
            && field.as_ref().is_none_or(|old| old == target)
        {
            *field = Some(target.clone());
        } else {
            self.cancel_conditional(cx);
        }
    }

    pub fn cancel_conditional(&mut self, cx: &mut Cx<Self>) {
        if let Some(sheet) = self.tab_mut().login.conditional.take() {
            if let Some((request, action)) = sheet.decline() {
                let _ = self.tab().post(&self.profile, request, action);
            }
            self.close_suggestions(cx);
        }
    }

    pub fn use_suggested_passkey(&mut self, index: usize, cx: &mut Cx<Self>) {
        let login = &self.tab().login;
        let Some(sheet) = login.conditional.as_ref() else { return };
        let Some(key) = login.passkeys().get(index) else { return };
        let Kind::Passwords { ceremony, .. } = &sheet.kind else { return };
        if !sheet.live(self) || !self.can_fill(false) || agent::invoking() || !cx.is_window_active() || !self.page.focus.is_focused(cx) {
            return self.cancel_conditional(cx);
        }
        let request = ceremony.request(Some(key));
        self.dismiss_suggestions(cx);
        if let Some(sheet) = &mut self.tab_mut().login.conditional {
            sheet.send(request, cx);
        }
    }

    pub fn resume_passkey(&mut self, cx: &mut Cx<Self>) {
        if let Some(reply) = self.tab_mut().login.conditional.as_mut().and_then(|sheet| sheet.returned.take()) {
            self.conditional_result(Some(reply), cx);
        }
    }

    fn conditional_result(&mut self, result: Option<Box<Response>>, cx: &mut Cx<Self>) {
        if !cx.is_window_active() && self.tab().login.confirming_passkey() && result.is_some() {
            if let Some(sheet) = self.tab_mut().login.conditional.as_mut() {
                sheet.returned = result;
            }
            return;
        }
        let Some(mut sheet) = self.tab_mut().login.conditional.take() else { return };
        let Some(answer) = sheet.answer.take() else { return };
        sheet.pending = None;
        let mut payload = Zeroizing::new(String::new());
        if self.showing_page()
            && cx.is_window_active()
            && (matches!(result.as_deref(), Some(Response::Passkeys { .. })) || self.field_ready(cx))
            && !self.profile.agent
            && !self.profile.private
            && self.tab().origin() == sheet.origin
            && crate::preferences::options().accounts
            && let Kind::Passwords { ceremony, suggestions, field, .. } = &mut sheet.kind
            && ceremony.eligible(&sheet.origin)
        {
            match result.as_deref() {
                Some(Response::Passkeys { passkeys }) if suggestions.is_empty() && !passkeys.is_empty() => {
                    suggestions.extend(passkeys.iter().take(64).cloned());
                    sheet.answer = Some(answer);
                    self.tab_mut().login.conditional = Some(sheet);
                    self.show_suggestions(cx);
                    return;
                }
                Some(signed @ Response::Assertion { .. }) if !suggestions.is_empty() && field.is_some() && field == &self.tab().login.field && self.page.focus.is_focused(cx) => {
                    *payload = serde_json::to_string(signed).unwrap_or_default();
                }
                Some(Response::OtherDevice) if ceremony.external && !suggestions.is_empty() && field.is_some() && field == &self.tab().login.field && self.page.focus.is_focused(cx) => {
                    payload.push_str("external")
                }
                _ => {}
            }
        }
        let _ = self.tab().post(&self.profile, answer, Action::Passwords { payload });
        self.show_suggestions(cx);
    }

    pub fn passkey_mut(&mut self) -> Option<&mut Sheet> {
        if let Question::Passkey(sheet) = &mut self.prompt.as_mut()?.question { Some(sheet) } else { None }
    }

    pub fn passkey_event(&mut self, index: usize, event: Change, cx: &mut Cx<Self>) {
        let active = index == self.selected;
        let tab = &self.tabs[index];
        let origin = tab.origin();
        let reject = |id| {
            let _ = tab.post(&self.profile, id, Action::Passwords { payload: Zeroizing::default() });
        };
        let mut sheet = match event {
            Change::ViewAskPasswords { answer_id, payload } => {
                let Ok(request) = serde_json::from_str::<Ceremony>(&payload) else { return reject(answer_id) };
                if !request.eligible(&origin) || !active || !self.showing_page() || !cx.is_window_active() || self.profile.agent {
                    return reject(answer_id);
                }
                if self.profile.private || !crate::preferences::options().accounts || !*crate::passwords::AVAILABLE {
                    let other = if request.external && !request.conditional { "external" } else { "" };
                    let _ = tab.post(&self.profile, answer_id, Action::Passwords { payload: Zeroizing::new(other.into()) });
                    return;
                }
                let target = tab.login.field.as_ref().filter(|f| f.matches_passkey(&request.url, request.space, request.document)).cloned();
                let mut sheet = Sheet::native(answer_id, request, target);
                if let Kind::Passwords { ceremony, .. } = &sheet.kind
                    && ceremony.conditional
                {
                    // A conditional request must not start the service or
                    // ask the user to unlock an empty or locked vault.
                    let list = Request::Passkeys { url: ceremony.url.clone(), rp_id: ceremony.rp_id.clone(), allow: ceremony.ids.clone() };
                    if ceremony.url != origin {
                        return reject(answer_id);
                    }
                    self.cancel_conditional(cx);
                    sheet.send(list, cx);
                    self.tab_mut().login.conditional = Some(Box::new(sheet));
                    return;
                }
                sheet
            }
            Change::ViewRequestPasskeyChoice { answer_id, kind, rp_id, options } => Sheet::request(answer_id, rp_id, Kind::Choice { kind, names: options }, origin),
            Change::ViewRequestPin { answer_id, reason, rp_id } => Sheet::request(answer_id, rp_id, Kind::Pin { wrong: reason == 1 || reason == 4 }, origin),
            Change::SecurityKey { answer_id, create, rp_id, qr } => Sheet::request(answer_id, rp_id, Kind::Key { create, modules: qr, phone: 0 }, origin),
            Change::ViewShowPasskeyMessage { message, rp_id } => Sheet::request(0, rp_id, Kind::Message(message), origin),
            Change::ViewUpdatePhonePrompt { state } => {
                if active && let Some(Sheet { kind: Kind::Key { phone, .. }, .. }) = self.passkey_mut() {
                    *phone = state;
                    cx.invalidate();
                }
                return;
            }
            Change::ViewDismissPasskeyPrompt => {
                if self.tabs[index].login.conditional.take().is_some() && active {
                    self.show_suggestions(cx);
                }
                if active
                    && let Some(sheet) = self.passkey_mut()
                    && !matches!(sheet.kind, Kind::Message(_))
                {
                    sheet.answer = None;
                    self.dismiss_prompt(cx);
                }
                return;
            }
            _ => return,
        };
        if !active || !sheet.live(self) || self.panel.is_some() || (self.prompt.is_some() && !matches!(self.prompt.as_ref().map(|p| &p.question), Some(Question::Passkey(_)))) {
            if let Some((request, action)) = sheet.decline() {
                let _ = tab.post(&self.profile, request, action);
            }
            return;
        }
        // Changing from the security key progress view to an account or
        // PIN question supersedes the Hub's previous cancel callback.
        if let Some(old) = self.passkey_mut()
            && matches!(old.kind, Kind::Key { .. })
        {
            old.answer = None;
        }
        if matches!(sheet.kind, Kind::Message(_)) {
            sheet.answer = None;
        }
        self.cancel_conditional(cx);
        self.ask(Question::Passkey(Box::new(sheet)), cx);
    }

    fn answer_passkey(&mut self, action: Action, cx: &mut Cx<Self>) {
        if let Some(request) = self.passkey_mut().and_then(|s| s.answer.take()) {
            let _ = self.tab().post(&self.profile, request, action);
        }
        self.dismiss_prompt(cx);
    }

    fn passkey_external(&mut self, cx: &mut Cx<Self>) {
        let Some(Question::Passkey(sheet)) = self.prompt.as_ref().map(|p| &p.question) else { return };
        if !agent::invoking()
            && cx.is_window_active()
            && sheet.live(self)
            && self.can_review(cx)
            && sheet.pending.is_none()
            && let Kind::Passwords { ceremony, .. } = &sheet.kind
            && ceremony.external
        {
            self.answer_passkey(Action::Passwords { payload: Zeroizing::new("external".into()) }, cx);
        }
    }

    pub fn authorize_passkey(&mut self, cx: &mut Cx<Self>) {
        if !cx.is_window_active() || agent::invoking() {
            return;
        }
        let Some(sheet) = self.passkey_mut() else { return };
        if sheet.pending.is_some() {
            return;
        }
        let action = match &sheet.kind {
            Kind::Passwords { ceremony, .. } => {
                sheet.send(ceremony.request(None), cx);
                return;
            }
            Kind::Choice { names, .. } => Action::PasskeyChoice { index: (sheet.selected < names.len()).then_some(sheet.selected as u32) },
            Kind::Pin { .. } => {
                let pin = Zeroizing::new(self.response.read(cx).text().to_owned());
                if pin.is_empty() || pin.len() > 63 {
                    return;
                }
                Action::Pin { pin: Some(pin) }
            }
            _ => return,
        };
        self.answer_passkey(action, cx);
    }

    pub fn passkey_reply(&mut self, id: u64, result: Option<Box<Response>>, cx: &mut Cx<Self>) {
        if self.tab().login.conditional.as_ref().and_then(|s| s.pending.as_ref()).is_some_and(|(request, _)| *request == id) {
            return self.conditional_result(result, cx);
        }
        let Some(Question::Passkey(sheet)) = self.prompt.as_ref().map(|p| &p.question) else { return };
        if sheet.pending.as_ref().is_none_or(|(request, _)| *request != id) {
            return;
        }
        if !sheet.live(self) {
            return self.dismiss_prompt(cx);
        }
        let sheet = self.passkey_mut().unwrap();
        sheet.pending = None;
        let Kind::Passwords { ceremony, issue, .. } = &mut sheet.kind else { return };
        let payload = match result.as_deref() {
            Some(answer @ Response::PasskeyCreated { .. }) if matches!(ceremony.operation, Operation::Registration { .. }) => serde_json::to_string(answer).unwrap_or_default(),
            Some(answer @ Response::Assertion { .. }) if matches!(ceremony.operation, Operation::Assertion { .. }) => serde_json::to_string(answer).unwrap_or_default(),
            Some(Response::OtherDevice) if ceremony.external => "external".into(),
            Some(Response::PasskeyExists) => "exists".into(),
            Some(Response::Declined) => return self.dismiss_prompt(cx),
            other => {
                *issue = Some(match other {
                    Some(Response::NoPasskey) => tr("Passwords has no matching passkey for this site."),
                    Some(Response::NotSetUp) => tr("Set up Passwords on this computer first."),
                    _ => tr("Passwords couldn’t complete this request."),
                });
                cx.invalidate();
                return;
            }
        };
        self.answer_passkey(Action::Passwords { payload: Zeroizing::new(payload) }, cx);
    }
}
