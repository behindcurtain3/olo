//! Saving a login stays in Browser's toolbar while the page remains usable.

use super::{Browser, Client, LoginState, Msg, next_id, popup::masked_name};
use olo_keychain::{CallError, Request, Response};
use olo_kit::{
    Cx, Element, ParentElement as _, Styled as _, agent, div, metrics as m, px,
    widgets::{Button, StringView, button_width},
    words::tr,
};
use std::time::Duration;
use zeroize::Zeroizing;

pub(super) struct Submission {
    id: u64,
    pub(super) document: u64,
    pub(super) origin: String,
    username: String,
    password: Zeroizing<String>,
    expiry: olo_kit::TimerId,
    client: Client,
    checking: bool,
    decision: Option<Decision>,
}

impl Drop for Submission {
    fn drop(&mut self) {
        self.client.cancel();
    }
}

pub enum Decision {
    Unlock,
    Waiting,
    New,
    Update { vault: String, id: String },
}

impl Decision {
    fn detail(&self, username: &str) -> String {
        match self {
            Self::Unlock => tr("Unlock Passwords to check whether you already saved this login.").into(),
            Self::Waiting => tr("Waiting for Passwords…").into(),
            Self::New => olo_kit::tr!("Save the login for “{}” in Passwords?", masked_name(username)),
            Self::Update { .. } => olo_kit::tr!("Update the password for “{}”?", masked_name(username)),
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Unlock | Self::Waiting => tr("Unlock Passwords"),
            Self::New => tr("Save Login"),
            Self::Update { .. } => tr("Update Password"),
        }
    }
}

impl LoginState {
    pub fn clear_offer(&mut self, cx: &mut Cx<Browser>) {
        if let Some(offer) = self.submission.take() {
            cx.cancel(offer.expiry);
        }
    }

    pub fn waiting_for_unlock(&self) -> bool {
        self.submission.as_ref().is_some_and(|o| matches!(o.decision, Some(Decision::Waiting)))
    }
}

// Only one submission may cross a navigation. The engine reports the
// originating document before starting the POST. Let the destination
// commit and finish loading before asking Passwords about the account.
impl Browser {
    pub fn offer_login(&mut self, origin: String, mut username: String, password: Zeroizing<String>, cx: &mut Cx<Self>) {
        if !crate::preferences::options().save_logins
            || !self.showing_page()
            || !cx.is_window_active()
            || self.profile.private
            || self.profile.agent
            || agent::invoking()
            || origin.is_empty()
            || self.tab().origin() != origin
            || password.is_empty()
            || password.len() > 4096
        {
            return;
        }
        self.tab_mut().login.clear_offer(cx);
        if username.is_empty()
            && let Some(picked) = self.tab().login.picked.as_ref()
            && picked.valid(&origin, std::time::Instant::now())
        {
            username.clone_from(&picked.username);
        }
        if username.trim().is_empty() || username.len() > 512 || username.chars().any(char::is_control) {
            return;
        }
        let id = next_id();
        let document = self.tab().generation + 1;
        let expiry = cx.after_do(Duration::from_secs(45), move |v, cx| {
            if v.tab().login.submission.as_ref().is_some_and(|offer| offer.id == id) {
                v.tab_mut().login.clear_offer(cx);
                cx.invalidate();
            }
        });
        self.tab_mut().login.submission = Some(Submission { id, origin, username, password, document, expiry, client: Client::default(), checking: false, decision: None });
    }

    pub fn saving_login(&self) -> bool {
        self.tab().login.submission.as_ref().is_some_and(|s| s.decision.is_some() && self.can_save(s.id))
    }

    pub fn save_bar(&self, cx: &Cx<Self>, width: f32) -> Option<Element> {
        if !self.showing_page() || self.expanded() || self.finding || self.editing || !self.saving_login() {
            return None;
        }
        let submission = self.tab().login.submission.as_ref()?;
        let decision = submission.decision.as_ref()?;
        let ticket = submission.id;
        let decline = tr("Not Now");
        let accept = decision.label();
        let buttons = button_width(decline, true) + button_width(accept, true) + m::TIGHT;
        let stacked = buttons + 2. * m::WINDOW_INSET + 240. > width;
        let title = decision.detail(&submission.username);
        let description = div().flex().flex_col().min_w_0().child(StringView::new(title).lines(3)).child(StringView::new(submission.origin.clone()).dim(true).small(true).lines(2));
        let actions = div()
            .flex()
            .gap(px(m::TIGHT))
            .items_center()
            .justify_end()
            .flex_shrink_0()
            .child(Button::new("Not Now").small().on_click(cx.listener(move |v, _, cx| v.finish_login(ticket, false, cx))))
            .child(Button::new(accept).small().enabled(!submission.checking).on_click(cx.listener(move |v, _, cx| v.finish_login(ticket, true, cx))));
        let bar = div().flex().flex_shrink_0().gap(px(m::TIGHT)).px(px(m::WINDOW_INSET)).py(px(m::TIGHT));
        Some(if stacked { bar.flex_col().child(description).child(actions) } else { bar.items_center().child(description.flex_1()).child(actions) })
    }

    pub fn can_save(&self, id: u64) -> bool {
        crate::preferences::options().save_logins
            && self.shown
            && self.panel.is_none()
            && !self.profile.agent
            && !self.profile.private
            && self.tab().login.submission.as_ref().is_some_and(|s| s.id == id && s.document == self.tab().generation && s.origin == self.tab().origin())
    }

    pub fn check_login(&mut self, unlock: bool, cx: &mut Cx<Self>) {
        let Some(offer) = &self.tab().login.submission else { return };
        let id = offer.id;
        if offer.checking || !self.can_save(id) || !cx.is_window_active() || agent::invoking() {
            return;
        }
        if !self.showing_page() {
            return self.tab_mut().login.clear_offer(cx);
        }
        let offer = self.tab_mut().login.submission.as_mut().unwrap();
        if unlock {
            if !matches!(offer.decision, Some(Decision::Unlock)) {
                return;
            }
            offer.decision = Some(Decision::Waiting);
            cx.invalidate();
        } else if offer.decision.is_some() {
            return;
        }
        offer.checking = true;
        let client = offer.client.clone();
        let request = Request::Check { url: offer.origin.clone(), username: offer.username.clone(), password: offer.password.to_string() };
        cx.work(
            move || {
                if unlock && !matches!(client.ask(&Request::Unlock), Ok(Response::Unlocked)) {
                    return None;
                }
                match client.call(&request).as_ref() {
                    Ok(Response::New) => Some(Decision::New),
                    Ok(Response::Changed { vault, id, .. }) => Some(Decision::Update { vault: vault.clone(), id: id.clone() }),
                    Ok(Response::Locked) | Err(CallError::NotRunning) if !unlock => Some(Decision::Unlock),
                    _ => None,
                }
            },
            move |reply| Msg::LoginChecked(id, reply),
        );
    }

    pub fn login_checked(&mut self, id: u64, reply: Option<Decision>, cx: &mut Cx<Self>) {
        if !self.can_save(id) {
            return;
        }
        if let Some(choice) = reply
            && self.showing_page()
        {
            let offer = self.tab_mut().login.submission.as_mut().unwrap();
            if !offer.checking {
                return;
            }
            offer.checking = false;
            offer.decision = Some(choice);
        } else {
            self.tab_mut().login.clear_offer(cx);
        }
        self.sync_protection(cx);
        cx.invalidate();
    }

    fn finish_login(&mut self, ticket: u64, accepted: bool, cx: &mut Cx<Self>) {
        if !self.can_save(ticket) || !self.showing_page() || !cx.is_window_active() || agent::invoking() {
            return;
        }
        if !accepted {
            self.tab_mut().login.clear_offer(cx);
            cx.invalidate();
            return;
        }
        if self.tab().login.submission.as_ref().is_some_and(|s| matches!(s.decision, Some(Decision::Unlock))) {
            return self.check_login(true, cx);
        }
        let Some(mut offer) = self.tab_mut().login.submission.take() else { return };
        cx.cancel(offer.expiry);
        cx.invalidate();
        let Some(choice) = offer.decision.take() else { return };
        let replace = match choice {
            Decision::New => None,
            Decision::Update { vault, id, .. } => Some((vault, id)),
            _ => return,
        };
        let title = url::Url::parse(&offer.origin).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_else(|| offer.origin.clone());
        let request = Request::Save { url: std::mem::take(&mut offer.origin), username: std::mem::take(&mut offer.username), password: std::mem::take(&mut *offer.password), title, replace };
        let tab = self.tab().id;
        let document = offer.document;
        cx.work(move || matches!(offer.client.ask(&request), Ok(Response::Saved { .. })), move |saved| Msg::LoginSaved(tab, document, saved));
    }
}
