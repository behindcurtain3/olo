//! Trusted decisions belong to the window. While a question is visible
//! the page has no external surface over it.

use crate::{
    Browser, Msg, next_id,
    session::{Edit, SavedUrl, clean_title},
};
use olo_browser_engine::{Action, Decision, Device, Identity};
use olo_kit::{
    Cx, Element, IntoElement as _, ParentElement as _, ScrollHandle, SightEvent, SightWatch, Styled as _, div, metrics as m, px, style,
    widgets::{ALERT_ICON, Button, MenuField, ScrollView, StringView, TextControl, Tone, alert_card, button_row, heading},
    words::tr,
};
use std::time::{Duration, Instant};

const CHECK_WINDOW: Duration = Duration::from_secs(1);

pub enum Question {
    Permission { answer: u64, name: String, origin: String, frame: Option<String>, devices: Vec<Device>, notice: bool, synthetic: bool },
    Clipboard(u64, Option<String>),
    Display(u64, String),
    BeforeUnload(u64),
    Alert(String),
    Confirm(String),
    Prompt(String, String),
    Chrome(url::Url, ScrollHandle),
    Bookmark(SavedUrl, String),
    ClearSite(String),
    Forget { sites: Vec<String>, site: usize, range: usize },
    QuitDownloads(crate::closing::DownloadCheck),
    Passkey(Box<crate::passkeys::Sheet>),
}

impl Question {
    pub fn forget(library: &crate::session::Library) -> Self {
        // Freeze the choices while the menu is open. Other windows may
        // add visits or clear their history before the user confirms.
        let mut sites: Vec<_> = library.recent.iter().map(|place| place.url.origin()).collect();
        sites.sort_unstable();
        sites.dedup();
        Self::Forget { sites, site: 0, range: 0 }
    }

    fn requires_sight(&self) -> bool {
        matches!(self, Self::Permission { notice: false, .. } | Self::Clipboard(..) | Self::Display(..))
    }

    fn stand_in(&self) -> bool {
        if matches!(self, Self::Display(..)) || matches!(self, Self::Permission { name, .. } if name == "geolocation") {
            return crate::share::fixture();
        }
        // Hub sets synthetic only for its in-process test devices.
        cfg!(debug_assertions)
            && matches!(self, Self::Permission { name, synthetic: true, .. } if matches!(name.as_str(),"camera"|"microphone"))
            && std::env::var_os("OLO_BROWSER_SYNTHETIC_INPUTS").is_some()
    }

    fn protected(&self) -> bool {
        self.requires_sight() || matches!(self, Self::Passkey(_))
    }

    fn field(&self) -> Option<&str> {
        match self {
            Self::Passkey(sheet) if sheet.pin() => Some(""),
            Self::Bookmark(..) => Some(""),
            Self::Prompt(_, value) => Some(value),
            _ => None,
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Passkey(_) => tr("Passkey"),
            Self::Permission { .. } => tr("Site Permissions"),
            Self::Display(..) => tr("Screen sharing"),
            Self::Clipboard(..) => tr("Read the clipboard?"),
            Self::BeforeUnload(_) => tr("Leave this page?"),
            Self::Alert(_) | Self::Confirm(_) | Self::Prompt(..) => tr("Message from this page"),
            Self::Bookmark(..) => tr("Add Bookmark"),
            Self::ClearSite(_) => tr("Clear site data?"),
            Self::Forget { .. } => tr("Clear browsing history?"),
            Self::Chrome(..) => tr("Open this address in Chrome?"),
            Self::QuitDownloads(_) => tr("Stop the downloads?"),
        }
    }

    fn detail(&self) -> String {
        match self {
            Self::Passkey(_) => String::new(),
            Self::Permission { notice: true, .. } => tr("The computer has blocked this device.").into(),
            Self::Permission { name, .. } => match name.as_str() {
                "camera" => tr("Allow this site to use your camera for this call?"),
                "microphone" => tr("Allow this site to use your microphone for this call?"),
                "geolocation" => tr("Share your location until you stop or leave this page?"),
                "notifications" => tr("Allow notifications from this site for this visit?"),
                _ => tr("Browser cannot grant this permission."),
            }
            .into(),
            Self::Display(..) => tr("Choose a window or screen to share with this site.").into(),
            Self::Clipboard(..) => tr("This site wants to read the text you copied.").into(),
            Self::BeforeUnload(_) => tr("You may lose changes you made on this page.").into(),
            Self::Alert(text) | Self::Confirm(text) | Self::Prompt(text, _) => clean_title(text),
            Self::Bookmark(_, name) => name.clone(),
            Self::ClearSite(_) => tr("Browser will remove cookies and stored data for this site and its embedded content. You may be signed out.").into(),
            Self::Forget { .. } => tr("Browser will remove your recent pages and history suggestions. Bookmarks will stay.").into(),
            Self::Chrome(url, _) => url[url::Position::BeforePath..].to_owned(),
            Self::QuitDownloads(_) => tr("Closing Browser now will stop unfinished downloads.").into(),
        }
    }

    fn accept(&self) -> &'static str {
        match self {
            Self::Permission { notice: false, .. } | Self::Clipboard(..) => tr("Allow Once"),
            Self::Display(..) => tr("Choose…"),
            Self::BeforeUnload(_) => tr("Leave Page"),
            Self::Bookmark(..) => tr("Add Bookmark"),
            Self::ClearSite(_) => tr("Clear Data"),
            Self::Forget { .. } => tr("Clear History"),
            Self::Chrome(..) => tr("Open in Chrome"),
            Self::QuitDownloads(_) => tr("Stop Downloads"),
            _ => tr("OK"),
        }
    }
}

pub struct Prompt {
    pub question: Question,
    token: u64,
    id: Identity,
    generation: u64,
    watch: Option<SightWatch>,
    shown: bool,
    checking: Option<Instant>,
    device: Option<usize>,
    expiry: Option<olo_kit::TimerId>,
}

#[derive(Default)]
struct PromptLayout {
    sites: Vec<StringView>,
    path_height: Option<f32>,
}

impl Prompt {
    fn live(&self, v: &Browser) -> bool {
        self.id == v.tab().id
            && self.generation == v.tab().generation
            && match &self.question {
                Question::Chrome(url, _) => v.tab().state.certificate_error.is_none() && crate::session::address(v.tab().url()).as_ref() == Some(url),
                Question::Passkey(sheet) => sheet.live(v),
                Question::ClearSite(origin) => !v.profile.agent && !origin.is_empty() && *origin == v.tab().origin() && v.tab().requested,
                Question::Display(_, origin) => v.may_share(origin),
                Question::Clipboard(..) => !crate::preferences::options().blocks.clipboard && !crate::capture::locked(),
                Question::Permission { origin, name, .. } => !crate::preferences::blocked(name) && !crate::capture::locked() && !origin.is_empty() && *origin == v.tab().origin(),
                _ => true,
            }
    }
}

impl Browser {
    pub fn sync_protection(&mut self, cx: &mut Cx<Self>) {
        let protected = self.profile.private
            || self.credentials.is_some()
            || self.saving_login()
            || self.tab().state.sensitive
            || self.tab().login.protecting()
            || self.prompt.as_ref().is_some_and(|p| p.question.protected());
        self.sync_input_method(protected, cx);
        olo_kit::agent::protect(cx, protected);
        self.reader_visibility(protected, cx);
    }

    fn arm_sight(&mut self, cx: &mut Cx<Self>) {
        let Some(p) = self.prompt.as_mut() else { return };
        if let Some(timer) = p.expiry.take() {
            cx.cancel(timer);
        }
        let token = next_id();
        p.token = token;
        p.shown = false;
        p.checking = None;
        p.watch.take();
        let target = cx.messenger();
        let watch = cx.watch_sight(move |event| {
            target.send(Msg::Sight(token, event));
        });
        cx.mark_sight(&watch);
        p.watch = Some(watch);
        p.expiry = Some(cx.after_do(Duration::from_secs(15), move |v, cx| v.check_expired(token, cx)));
        cx.invalidate();
    }

    pub fn ask(&mut self, question: Question, cx: &mut Cx<Self>) {
        self.dismiss_prompt(cx);
        self.end_address_edit(cx);
        self.cancel_input(cx);
        self.clear_surface(cx);
        let token = next_id();
        let device = match &question {
            Question::Permission { devices, .. } => devices.iter().position(|device| device.default).or_else(|| (!devices.is_empty()).then_some(0)),
            _ => None,
        };
        if let Some(initial) = question.field() {
            let concealed = matches!(&question, Question::Passkey(sheet) if sheet.pin());
            self.response.update(cx, |f, cx| {
                f.set_password(concealed, cx);
                f.set_text(initial, cx);
            });
            self.response.focus(cx);
        }
        let guarded = question.requires_sight();
        if guarded {
            self.status.clear();
        }
        self.tab_mut().auth = question.protected();
        self.prompt = Some(Prompt { question, token, id: self.tab().id, generation: self.tab().generation, watch: None, shown: !guarded, checking: None, device, expiry: None });
        self.watch_input(cx);
        self.sync_protection(cx);
        if guarded {
            if !self.shown || self.profile.agent || !self.prompt.as_ref().unwrap().live(self) {
                self.dismiss_prompt(cx);
                return;
            }
            self.arm_sight(cx);
        }
        cx.invalidate();
    }

    pub fn sight(&mut self, token: u64, event: SightEvent, cx: &mut Cx<Self>) {
        let Some(prompt) = &self.prompt else { return };
        if prompt.token != token {
            return;
        }
        if !prompt.live(self) || !self.shown {
            return self.dismiss_prompt(cx);
        }
        match event {
            SightEvent::Shown { local, .. } if !prompt.shown && (local || prompt.question.stand_in()) => {
                if let Question::Permission { answer, .. } = prompt.question {
                    let _ = self.tab().post(&self.profile, answer, Action::PermissionShown);
                }
                let prompt = self.prompt.as_mut().unwrap();
                if let Some(timer) = prompt.expiry.take() {
                    cx.cancel(timer);
                }
                prompt.shown = true;
                cx.invalidate();
            }
            SightEvent::Checked { serial, seen } if serial == token as u32 => {
                if let Some(start) = prompt.checking {
                    self.finish_prompt(seen.is_ok() && start.elapsed() < CHECK_WINDOW, false, cx);
                }
            }
            SightEvent::Hidden(_) if !prompt.shown => {}
            SightEvent::Hidden(_) | SightEvent::Lost(_) | SightEvent::Ended(_) | SightEvent::Shown { local: false, .. } => {
                self.dismiss_prompt(cx);
                self.status = tr("Browser cancelled the request because the window was not visible.").into();
                cx.invalidate();
            }
            _ => {}
        }
    }

    pub fn check_expired(&mut self, token: u64, cx: &mut Cx<Self>) {
        if let Some(prompt) = &self.prompt
            && prompt.token == token
            && (!prompt.shown || prompt.checking.is_some_and(|start| start.elapsed() >= CHECK_WINDOW))
        {
            self.dismiss_prompt(cx);
        }
    }

    pub fn can_review(&self, cx: &Cx<Self>) -> bool {
        self.prompt.as_ref().is_some_and(|p| self.prompt_layout(p, cx).is_some())
    }

    pub fn accept(&mut self, cx: &mut Cx<Self>) {
        let Some(p) = &self.prompt else { return };
        if !p.live(self) {
            return self.dismiss_prompt(cx);
        }
        if !p.shown || p.checking.is_some() || olo_kit::agent::invoking() || !cx.is_window_active() || !self.can_review(cx) {
            return;
        }
        if matches!(p.question, Question::Passkey(_)) {
            return self.authorize_passkey(cx);
        }
        if let Some(watch) = &p.watch {
            let token = p.token;
            cx.check_sight(watch, token as u32);
            let p = self.prompt.as_mut().unwrap();
            p.checking = Some(Instant::now());
            p.expiry = Some(cx.after_do(CHECK_WINDOW, move |v, cx| v.check_expired(token, cx)));
            cx.invalidate();
        } else if !p.question.requires_sight() {
            self.finish_prompt(true, false, cx);
        }
    }

    pub fn dismiss_prompt(&mut self, cx: &mut Cx<Self>) {
        self.finish_prompt(false, false, cx);
    }

    fn finish_prompt(&mut self, accepted: bool, block: bool, cx: &mut Cx<Self>) {
        let Some(p) = self.prompt.take() else { return };
        if let Some(timer) = p.expiry {
            cx.cancel(timer);
        }
        self.tab_mut().auth = false;
        // The script may have been waiting for the user's answer.
        if p.id == self.tab().id && !self.tab().awaiting.is_empty() {
            self.tab_mut().restart_input_deadline();
            self.watch_input(cx);
        }
        self.sync_protection(cx);
        let allowed = accepted && p.live(self) && cx.is_window_active() && !olo_kit::agent::invoking() && self.prompt_layout(&p, cx).is_some();
        if allowed && let Question::Permission { name, devices, notice: false, .. } = &p.question {
            let label = p.device.and_then(|index| devices.get(index)).map(|device| clean_title(&device.name));
            match name.as_str() {
                "camera" => self.tab_mut().capture.camera = Some(label.unwrap_or_else(|| tr("Default camera").into())),
                "microphone" => self.tab_mut().capture.microphone = Some(label.unwrap_or_else(|| tr("Default microphone").into())),
                _ => {}
            }
        }
        let answer = |request, action| {
            let _ = self.profile.send(Some(p.id), self.tab().view, request, action);
        };
        match p.question {
            Question::Passkey(sheet) => {
                if let Some((request, action)) = sheet.decline() {
                    answer(request, action);
                }
            }
            Question::Permission { answer: request, notice, .. } => {
                let decision = if allowed && !notice {
                    Decision::Once
                } else if block {
                    Decision::Block
                } else {
                    Decision::Cancel
                };
                answer(request, Action::Permission { decision, device: p.device });
            }
            Question::Display(ticket, _) if allowed => self.choose_display(ticket, cx),
            Question::Display(ticket, _) => answer(ticket, Action::StopDisplay),
            Question::BeforeUnload(request) => {
                answer(request, Action::Answer { accepted: allowed });
                self.time_close(cx);
            }
            Question::Clipboard(request, _) => {
                if allowed {
                    self.paste(request, cx);
                } else {
                    answer(request, Action::Clipboard { text: String::new() });
                }
            }
            Question::Alert(_) => answer(next_id(), Action::AlertClosed),
            Question::Confirm(_) => answer(next_id(), Action::ConfirmClosed { accepted: allowed }),
            Question::Prompt(..) => {
                let response = allowed.then(|| self.response.read(cx).text().to_owned());
                answer(next_id(), Action::PromptClosed { response });
            }
            Question::Bookmark(url, title) if allowed => {
                if let Some(store) = self.library_writer(cx) {
                    let folder = self.response.read(cx).text().trim().to_owned();
                    store.edit(Edit::Bookmark { url, title, folder: Some(folder) });
                }
            }
            Question::ClearSite(origin) if allowed => self.action(Action::ClearSiteData { origin }, cx),
            Question::Forget { sites, site, range } if allowed => {
                if let Some(store) = self.library_writer(cx)
                    && site <= sites.len()
                    && let Some(seconds) = [3600, 86400, 7 * 86400, 30 * 86400, i64::MAX].get(range)
                    && let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                {
                    let since = (now.as_secs() as i64 - seconds).max(0);
                    let origin = site.checked_sub(1).map(|i| sites[i].clone());
                    store.edit(Edit::Forget { origin, since });
                }
            }
            Question::Chrome(url, _) if allowed && !self.profile.private && !self.profile.agent => {
                cx.work(
                    move || olo_xdg::open::open_with(&olo_xdg::open::Handler::Ours("olo-chrome"), &[url.to_string().into()]),
                    |result| match result {
                        Ok(()) => Msg::Command("dismiss".into()),
                        Err(e) => Msg::StoreError(e.to_string()),
                    },
                );
            }
            Question::QuitDownloads(check) if allowed => self.approve_stop(check, cx),
            _ => {}
        }
        self.response.update(cx, |field, cx| field.clear_secret(cx));
        self.resume_document(cx);
    }

    // An approval must show each complete site, including the port. Keep
    // the normal single-line row where it fits. For long names, check
    // the room left by the window controls again on Return and after
    // the compositor confirms visibility, since a tile can change size.
    fn prompt_layout(&self, p: &Prompt, cx: &Cx<Self>) -> Option<PromptLayout> {
        let origin = self.tab().origin();
        let mut sites = match &p.question {
            Question::Passkey(sheet) => sheet.sites(),
            Question::Chrome(url, _) => vec![StringView::new(url.origin().ascii_serialization()).bold(true)],
            Question::Forget { .. } | Question::QuitDownloads(_) => return Some(PromptLayout::default()),
            _ if origin.is_empty() => return Some(PromptLayout::default()),
            _ => vec![StringView::new(origin).bold(true)],
        };
        if let Question::Permission { frame: Some(frame), .. } | Question::Clipboard(_, Some(frame)) = &p.question {
            sites.push(StringView::new(olo_kit::tr!("Request from the frame at {}", frame)));
        }
        let size = cx.viewport_size();
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        let compact = h < 360.;
        let (limit, inset, gap, extra) = match &p.question {
            Question::Passkey(sheet) => (494., m::TIGHT, if h < 450. { m::TIGHT } else { m::SPACING }, sheet.code_size(h < 450.)),
            Question::BeforeUnload(_) => (482., m::SPACING, m::TIGHT, 0.),
            _ => (482., if w < 540. { m::TIGHT } else { m::WINDOW_INSET }, m::TIGHT, 0.),
        };
        let mut width = (w - 2. * m::TIGHT).min(limit) - 2. * inset;
        if matches!(p.question, Question::BeforeUnload(_)) {
            width -= ALERT_ICON + m::SPACING;
        }
        let pitch = style::PLAIN_SIZE * style::LINE_HEIGHT;
        let handoff = matches!(p.question, Question::Chrome(..));
        let mut needed = 0.;
        let sites = sites
            .into_iter()
            .map(|site| {
                let lines = site.lines_at(width);
                let wrap = handoff || lines > 1;
                needed += gap + if wrap { lines as f32 * pitch } else { m::CONTROL_HEIGHT };
                site.wrap(wrap).cut(!wrap)
            })
            .collect();
        let mut room = h - m::MENU_BAR_HEIGHT - 2. * (m::TIGHT + inset);
        if !compact {
            room -= olo_kit::widgets::STRIP_HEIGHT + 2. * m::TOOLBAR_HEIGHT;
            if self.finding {
                room -= m::TOOLBAR_HEIGHT;
            }
        }
        // Title, consequence and buttons, plus the fields in this request.
        let title = if handoff { heading(p.question.title()).lines_at(width) as f32 * pitch } else { m::LABEL_ROW };
        needed += title + 2. * pitch + m::CONTROL_HEIGHT + 2. * gap;
        let additional = match &p.question {
            Question::Passkey(_) => 1,
            _ => usize::from(p.device.is_some()) + usize::from(p.question.stand_in()) + usize::from(p.question.field().is_some()),
        };
        needed += additional as f32 * (m::CONTROL_HEIGHT + gap) + extra;
        if needed > room {
            return None;
        }
        // Keep the destination above the part that scrolls. A path or
        // query can be much longer than the window.
        let path_room = room - needed + 2. * pitch;
        let path_height = if handoff && StringView::new(p.question.detail()).lines_at(width) as f32 * pitch > path_room.min(6. * pitch) {
            // The sunken frame has two strokes on each edge. Give the
            // view whole rows and leave the margins outside the text.
            let scale = olo_kit::scale_factor();
            let inset = 2. * m::TIGHT + 4. * style::line_pixels(scale) / scale;
            let rows = ((path_room - inset) / pitch).floor().min(6.);
            if rows < 1. {
                return None;
            }
            Some(rows * pitch + inset)
        } else {
            None
        };
        Some(PromptLayout { sites, path_height })
    }

    pub fn prompt_body(&self, p: &Prompt, cx: &mut Cx<Self>) -> Element {
        let centre = || div().size_full().flex().items_center().justify_center().p(px(m::TIGHT));
        let Some(PromptLayout { sites, path_height }) = self.prompt_layout(p, cx) else {
            let cancel = Button::new("Cancel").default(true).on_click(cx.listener(|v, _, cx| v.dismiss_prompt(cx)));
            let notice = alert_card(Tone::Note, p.question.title(), tr("Make the window larger to review this request."), button_row().child(cancel));
            return centre().child(div().w_full().max_w(px(482.)).child(notice));
        };
        match &p.question {
            Question::Passkey(sheet) => return sheet.body(self, cx, sites),
            Question::BeforeUnload(_) | Question::QuitDownloads(_) => {
                let (subject, finished) = match &p.question {
                    Question::QuitDownloads(check) => check.progress(&self.profile.transfers.snapshot()),
                    _ => (self.tab().origin(), None),
                };
                let (tone, title, detail, accept) = if let Some(outcome) = finished {
                    // A transfer can finish while the warning is open.
                    // Keep the window open until the user decides.
                    let action = if matches!(p.question, Question::QuitDownloads(crate::closing::DownloadCheck::BeforeQuit(_))) { tr("Quit") } else { tr("Close Window") };
                    (Tone::Note, tr("Downloads"), format!("{subject}\n{outcome}"), action)
                } else {
                    let mut detail = p.question.detail();
                    if !subject.is_empty() {
                        detail = format!("{subject}\n{detail}");
                    }
                    (Tone::Warning, p.question.title(), detail, p.question.accept())
                };
                let actions = button_row()
                    .flex_wrap()
                    .child(Button::new("Cancel").default(true).on_click(cx.listener(|v, _, cx| v.dismiss_prompt(cx))))
                    .child(Button::new(accept).on_click(cx.listener(|v, _, cx| v.accept(cx))));
                let warning = alert_card(tone, title, detail, actions);
                return centre().child(div().w_full().max_w(px(482.)).child(warning));
            }
            _ => {}
        }
        let narrow = f32::from(cx.viewport_size().width) < 540.;
        // Give the title and destination the same width. Labels sized
        // to the glyphs can round their left edges to different pixels.
        let title = heading(p.question.title()).wrap(matches!(p.question, Question::Chrome(..)));
        let mut card = div().flex().flex_col().gap(px(m::TIGHT)).child(title).children(sites);
        if p.question.stand_in() {
            card = card.child(StringView::new("Test device").dim(true));
        }
        let detail = StringView::new(p.question.detail()).wrap(true);
        card = match (&p.question, path_height) {
            (Question::Chrome(_, scroll), Some(height)) => card.child(div().h(px(height)).child(ScrollView::new(scroll).margin(m::TIGHT, m::TIGHT).child(div().px(px(m::TIGHT)).child(detail)))),
            (Question::Chrome(..), None) => card.child(detail),
            _ => card.child(detail.lines(if narrow { 2 } else { 3 })),
        };
        if let Question::Forget { sites, site, range } = &p.question {
            let mut options = vec![tr("All sites").into()];
            options.extend(sites.iter().cloned().map(Into::into));
            let token = p.token;
            let width = (f32::from(cx.viewport_size().width) - 2. * m::TIGHT).min(482.) - 2. * if narrow { m::TIGHT } else { m::WINDOW_INSET };
            let origins = MenuField::new("history-sites", options, *site).label("Site").label_shown_open().width(width).on_change(cx.listener(move |v, i: &usize, cx| {
                if let Some(p) = &mut v.prompt
                    && p.token == token
                    && let Question::Forget { site, .. } = &mut p.question
                {
                    *site = *i;
                    cx.invalidate();
                }
            }));
            let ranges = [tr("Last hour"), tr("Last day"), tr("Last 7 days"), tr("Last 30 days"), tr("All time")];
            let time =
                MenuField::new("history-range", ranges.into_iter().map(Into::into).collect(), *range).label("When").label_shown_open().width(width).on_change(cx.listener(move |v, i: &usize, cx| {
                    if let Some(p) = &mut v.prompt
                        && p.token == token
                        && let Question::Forget { range, .. } = &mut p.question
                    {
                        *range = *i;
                        cx.invalidate();
                    }
                }));
            card = card.child(origins).child(time);
        }
        if let Question::Permission { devices, .. } = &p.question
            && let Some(index) = p.device
        {
            if devices.len() == 1 {
                card = card.child(StringView::new(clean_title(&devices[index].name)).cut(true));
            } else {
                let names = devices.iter().map(|d| clean_title(&d.name).into()).collect();
                let choice = MenuField::new("capture-devices", names, index).label("Device").label_shown_open().on_change(cx.listener(move |v, selected: &usize, cx| {
                    if let Some(p) = &mut v.prompt
                        && let Question::Permission { devices, .. } = &p.question
                        && *selected < devices.len()
                        && p.device != Some(*selected)
                    {
                        p.device = Some(*selected);
                        v.arm_sight(cx);
                    }
                }));
                card = card.child(choice);
            }
        }
        if p.question.field().is_some() {
            let label = if matches!(p.question, Question::Bookmark(..)) { tr("Folder") } else { tr("Response") };
            card = card.child(TextControl::new(cx, &self.response).label(label));
        }
        let mut actions = button_row().flex_wrap();
        if !matches!(p.question, Question::Alert(_) | Question::Permission { notice: true, .. }) {
            let permission = matches!(p.question, Question::Permission { .. });
            let deny = if permission { tr("Block") } else { tr("Cancel") };
            actions = actions.child(Button::new(deny).on_click(cx.listener(move |v, _, cx| v.finish_prompt(false, permission, cx))));
        }
        actions = actions.child(Button::new(p.question.accept()).enabled(p.shown && p.checking.is_none()).on_click(cx.listener(|v, _, cx| v.accept(cx))));
        centre().child(card.w_full().max_w(px(482.)).p(px(if narrow { m::TIGHT } else { m::WINDOW_INSET })).child(actions.into_element()))
    }
}
