//! Only the current renderer can update a tab. A reply that crosses
//! navigation is checked again before it can affect the page.

use super::{
    AppEvent, Browser, Msg, Open, app, next_id,
    prompt::Question,
    session::{self, Edit, Record, SavedUrl},
    tabs::{Blocker, Life},
};
use olo_browser_engine::{Action, Change, Decision, Event, PageState};
use olo_kit::{
    Bounds, ClipboardItem, Cx, clipboard,
    file_panel::{self, FilePanel, PanelResult},
    point, px, size,
    words::tr,
};
use std::{
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};

impl Browser {
    fn global(&mut self, change: Change, cx: &mut Cx<Self>) {
        match change {
            Change::OpenFromNotification { url }
                if self.prompt.is_none() && !self.profile.private && !self.profile.agent && !crate::capture::locked() && !crate::preferences::blocked("notifications") =>
            {
                if let Some(origin) = session::address(&url) {
                    self.open_tab(Record::blank(next_id()), Some(origin.into()), true, cx);
                    cx.activate_window();
                }
            }
            Change::Related { token, active, window, url } => {
                let mut tab = crate::tabs::Tab::blank(self.profile.number, self.id);
                tab.related = Some(token);
                tab.pending_url = Some(url.filter(|url| url.len() <= olo_browser_engine::MAX_ADDRESS).unwrap_or_else(|| "about:blank".into()));
                if window {
                    app(AppEvent::Open(self.profile.clone(), Open::Moved(Box::new(tab))));
                } else {
                    if !active && let Some(viewport) = self.page.viewport {
                        tab.hidden = Some(std::time::Instant::now());
                        tab.open(&self.profile, viewport, self.page.dark, self.page.hz, false);
                    }
                    self.insert_tab(tab, active, cx);
                }
            }
            Change::AppOpenUrlInNewTab { url, activate_tab, source_view_id } => {
                if source_view_id.is_some_and(|view| !self.tabs.iter().any(|t| t.view == view)) {
                    return;
                }
                if let Some(url) = session::address(&url) {
                    self.open_tab(Record::blank(next_id()), Some(url.into()), activate_tab == 0, cx);
                }
            }
            Change::AppOpenUrlsInNewTabs { urls } => {
                for url in urls.into_iter().take(32).rev() {
                    if let Some(url) = session::address(&url) {
                        self.open_tab(Record::blank(next_id()), Some(url.into()), false, cx);
                    }
                }
            }
            Change::AppOpenUrlInNewWindow { url, .. } => {
                if let Some(url) = session::address(&url) {
                    app(AppEvent::Open(self.profile.clone(), Open::New(vec![url.into()], None)));
                }
            }
            Change::AppDisplayErrorDialog { message } | Change::Error { message } => {
                self.status = session::clean_title(&message);
                cx.invalidate();
            }
            Change::AppAskUserForDownloadPath { request_id, file } => {
                let name =
                    Path::new(&file).file_name().and_then(|p| p.to_str()).map(session::clean_title).filter(|s| !s.is_empty() && !s.starts_with('.')).unwrap_or_else(|| tr("Download").to_owned());
                cx.work(
                    || olo_xdg::user_dir("DOWNLOAD").unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Downloads")),
                    move |folder| Msg::ChooseDownload(request_id, name, folder),
                );
            }
            _ => {}
        }
    }

    pub fn paste(&self, request: u64, cx: &mut Cx<Self>) {
        let target = cx.messenger();
        let generation = self.tab().generation;
        let id = self.tab().id;
        clipboard::paste_item(move |item| {
            target.send(Msg::Clipboard(id, generation, request, item.and_then(|i| i.text()).unwrap_or_default()));
        });
    }

    pub fn download_path(&mut self, request: u64, name: String, folder: PathBuf, cx: &mut Cx<Self>) {
        if crate::capture::locked() || !self.showing_page() || !cx.is_window_active() || self.file_panel_open(cx) || self.upload.is_some() {
            let _ = self.profile.send(None, 0, request, Action::DownloadPath { path: None });
            return;
        }
        let owner = self.profile.clone();
        let panel = FilePanel::save(folder, name);
        self.files = file_panel::show_here(cx, "Save Download", panel, move |answer| {
            let path = match answer.result {
                PanelResult::Chosen(path) => path.to_str().map(String::from),
                _ => None,
            };
            let _ = owner.send(None, 0, request, Action::DownloadPath { path });
        });
        if let Some(panel) = self.files {
            if self.profile.private || !self.profile.agent {
                panel.with(cx, |window| olo_kit::agent::protect(window, true));
            }
        } else {
            let _ = self.profile.send(None, 0, request, Action::DownloadPath { path: None });
        }
    }

    fn state(&mut self, index: usize, state: PageState, cx: &mut Cx<Self>) {
        let selected = index == self.selected;
        let tab = &mut self.tabs[index];
        if tab.state == state {
            return;
        }
        let title_changed = !state.title.is_empty() && state.title != tab.record.title;
        if title_changed {
            tab.record.title = session::clean_title(&state.title);
        }
        let zoom_changed = state.zoom != tab.record.zoom && (0.25..=5.).contains(&state.zoom);
        if zoom_changed {
            tab.record.zoom = state.zoom;
        }
        if state.crashed {
            tab.hung = false;
            let reason = if state.memory_limit { tr("This page ran out of memory.") } else { tr("The process showing this page stopped.") };
            tab.error = Some(crate::tabs::PageError::Failed(reason.into()));
            tab.awaiting.clear();
        }
        if tab.state.loading != state.loading || tab.state.playing != state.playing || tab.state.editing != state.editing {
            tab.blocked = None;
        }
        // History changes and fragment navigation keep the document.
        // Update the address without resetting its focus or pending edits.
        let address_changed = state.url != tab.state.url
            && state.document_serial != 0
            && state.document_serial == tab.state.document_serial
            && state.document_space == tab.state.document_space
            && !tab.committed.is_empty()
            && tab.committed == tab.state.url;
        if address_changed {
            tab.committed.clone_from(&state.url);
        }
        if tab.state.loading && !state.loading && !tab.committed.is_empty() {
            tab.pending_url = None;
        }
        let certificate_changed = tab.state.certificate_error != state.certificate_error;
        let changed = address_changed
            || certificate_changed
            || tab.state.error_document != state.error_document
            || tab.state.loading != state.loading
            || tab.state.crashed != state.crashed
            || tab.state.back != state.back
            || tab.state.forward != state.forward
            || tab.state.playing != state.playing
            || tab.state.muted != state.muted
            || tab.state.editing != state.editing
            || tab.state.sensitive != state.sensitive
            || tab.state.camera != state.camera
            || tab.state.microphone != state.microphone
            || tab.state.location != state.location
            || tab.state.blocked != state.blocked
            || tab.state.shield != state.shield
            || tab.state.shield_site != state.shield_site
            || tab.state.permissions != state.permissions;
        for (ended, name) in [(tab.state.camera && !state.camera, "camera"), (tab.state.microphone && !state.microphone, "microphone"), (tab.state.location && !state.location, "geolocation")] {
            if ended && state.permissions.iter().any(|p| p.name == name && p.live) {
                let _ = tab.post(&self.profile, next_id(), Action::RevokePermission { origin: tab.origin(), name: name.into() });
            }
        }
        // A grant may have been in flight when the person blocked the device.
        if state.permissions != tab.state.permissions {
            for grant in &state.permissions {
                if grant.live && crate::preferences::blocked(&grant.name) {
                    let _ = tab.post(&self.profile, next_id(), Action::RevokePermission { origin: tab.origin(), name: grant.name.clone() });
                }
            }
        }
        tab.capture.update(tab.id, &tab.state, &state);
        let caret_moved = tab.state.caret != state.caret;
        let caret = state.caret;
        tab.state = state;
        if selected {
            if self.tab().state.crashed {
                self.cancel_upload(cx);
            }
            if address_changed && !self.editing {
                self.sync_address(cx);
            }
            self.sync_protection(cx);
            if self.tab().error.is_some() || self.tab().state.certificate_error.is_some() {
                self.clear_surface(cx);
                self.dismiss_prompt(cx);
                if self.finding && self.tab().state.certificate_error.is_some() {
                    self.perform("end-find", cx);
                }
            } else if certificate_changed {
                self.page.reset();
            }
            if caret_moved {
                self.reader_changed(self.tab().id, cx);
            }
            if self.page.focus.is_focused(cx)
                && self.showing_page()
                && let Some([x, y, w, h]) = caret
            {
                self.page.caret(cx, x, y, w, h);
            }
            self.update_title(cx);
        }
        self.reschedule(cx);
        if title_changed || zoom_changed {
            self.checkpoint();
        }
        if title_changed || zoom_changed || changed {
            cx.invalidate();
        }
    }

    fn commit(&mut self, index: usize, cx: &mut Cx<Self>) {
        if index == self.selected {
            if self.preview.is_some() {
                self.show_panel(None, cx);
            }
            self.cancel_upload(cx);
            self.dismiss_prompt(cx);
            self.cancel_input(cx);
        }
        if self.tabs[index].generation != 0 {
            // The Hub checks device grants against each document. A late revoke here could stop its successor.
            self.tabs[index].stop_display(&self.profile);
        }
        let current = &mut self.tabs[index];
        current.generation += 1;
        current.icon = None;
        current.committed = current.state.url.clone();
        current.login.navigate(&current.origin(), current.generation, cx);
        current.pending_url = None;
        current.draft = false;
        current.blocked = None;
        current.awaiting.clear();
        current.hung = false;
        if index == self.selected {
            if !self.editing {
                self.sync_address(cx);
            }
            self.sync_protection(cx);
            self.watch_input(cx);
            self.status.clear();
        }
        self.update_title(cx);
        self.reschedule(cx);
        cx.invalidate();
    }

    pub fn event(&mut self, event: Event, cx: &mut Cx<Self>) {
        let Event { id, view, change } = event;
        let Some(id) = id else { return self.global(change, cx) };
        let Some(i) = self.tabs.iter().position(|tab| tab.id == id && tab.requested) else {
            if let Change::PipOpen { player, .. } = change {
                let _ = self.profile.send(Some(id), player, next_id(), Action::PipEnd { keep_playing: true });
            }
            if let Change::Related { token, .. } = change {
                let _ = self.profile.send(None, 0, next_id(), Action::ForgetRelated { token });
            }
            return;
        };
        if view != 0 {
            if self.tabs[i].view != 0 && self.tabs[i].view != view {
                return;
            }
            self.tabs[i].view = view;
        }
        let active = self.selected == i;
        match change {
            Change::Related { .. } | Change::AppOpenUrlInNewTab { .. } => return self.global(change, cx),
            Change::ViewDocumentCount { request, count } => return self.count_documents(id, request, count, cx),
            Change::FocusFromNotification if !self.profile.private && !self.profile.agent && !crate::capture::locked() && !crate::preferences::blocked("notifications") && self.prompt.is_none() => {
                self.select(i, cx);
                self.show_panel(None, cx);
                cx.activate_window();
            }
            Change::State(state) => return self.state(i, state, cx),
            Change::Favicon { width, height, premultiplied, pixels } => {
                self.tabs[i].icon = crate::favicon::Favicon::read(width, height, premultiplied, pixels);
                cx.invalidate();
                return;
            }
            Change::PipOpen { player, width, height } => self.pop_out(i, player, width, height, cx),
            Change::History { entries, at } => {
                let tab = &mut self.tabs[i];
                tab.record.set_history(entries, at);
                self.checkpoint();
                self.reschedule(cx);
                return;
            }
            Change::Context { editable, selected, link, media, guesses, .. } if active && self.showing_page() && cx.is_window_active() => {
                self.page_menu(editable, selected, link, media, guesses, cx);
            }
            Change::ViewAskPasswords { .. }
            | Change::ViewRequestPasskeyChoice { .. }
            | Change::ViewRequestPin { .. }
            | Change::SecurityKey { .. }
            | Change::ViewUpdatePhonePrompt { .. }
            | Change::ViewShowPasskeyMessage { .. }
            | Change::ViewDismissPasskeyPrompt => {
                return self.passkey_event(i, change, cx);
            }
            Change::FilePicker { request, origin, multiple, accepts } => return self.choose_files(i, request, origin, multiple, accepts, cx),
            Change::ViewOfferLogin { origin, username, password } if active => {
                return self.offer_login(origin, username, password, cx);
            }
            Change::ViewLoginFilled { ticket, accepted } if active => return self.filled_field(ticket, accepted, cx),
            Change::ViewOtpImage { request, origin, image } if active => return self.otp_image(request, origin, image, cx),
            Change::ViewLoginField { ticket, origin, purpose, field_key } => {
                return self.field_focus(i, crate::passwords::Field::new(ticket, origin, purpose, field_key), cx);
            }
            Change::ViewVisitedPage { url, title } if crate::preferences::options().visits => {
                if let (Some(store), Some(url)) = (&self.profile.store, SavedUrl::new(&url)) {
                    store.edit(Edit::Visit { url, title: title.unwrap_or_default() });
                }
                return;
            }
            Change::ViewVisitedPageTitleChange { url, title } if crate::preferences::options().visits => {
                if let (Some(store), Some(url)) = (&self.profile.store, SavedUrl::new(&url)) {
                    store.edit(Edit::Title { url, title });
                }
                return;
            }
            Change::ViewFullscreenWindow => return self.enter_fullscreen(id, cx),
            Change::ViewExitFullscreenWindow => {
                self.exit_fullscreen(Some(id), cx);
                return;
            }
            Change::ViewLoadStart => {
                if active {
                    self.close_suggestions(cx);
                    self.cancel_conditional(cx);
                    self.tab_mut().login.forget_field();
                    self.exit_fullscreen(None, cx);
                    self.cancel_upload(cx);
                    self.dismiss_prompt(cx);
                }
                self.tabs[i].state.loading = true;
            }
            Change::ViewTopLevelNavigationCommit => return self.commit(i, cx),
            Change::ViewLoadFinish { url } => {
                let _ = self.profile.send(None, 0, next_id(), Action::Processes);
                self.tabs[i].state.loading = false;
                if self.tabs[i].committed.is_empty() && url != "about:blank" {
                    self.tabs[i].state.url = url;
                    self.commit(i, cx);
                }
                if active {
                    self.check_login(false, cx);
                    self.scan_after_action(true, cx);
                }
                self.checkpoint();
            }
            Change::ViewLinkHover { url } if active => self.status = session::clean_title(&url),
            Change::ViewLinkUnhover if active => self.status.clear(),
            Change::ViewReleaseInput { input_id } | Change::ViewFinishHandlingMouseEvent { input_id } | Change::ViewFinishHandlingKeyEvent { input_id } => {
                // The hub can finish and then release the same input.
                // Neither reply acknowledges a later key in the batch.
                let tab = &mut self.tabs[i];
                if let Ok(index) = tab.awaiting.binary_search_by_key(&input_id, |&(request, _)| request) {
                    tab.awaiting.remove(index);
                    if index != 0 {
                        return;
                    }
                } else if tab.awaiting.front().is_some_and(|&(id, _)| id == 0) {
                    tab.awaiting.pop_front();
                } else {
                    return;
                }
                if tab.hung {
                    tab.hung = false;
                    if active {
                        self.resume_document(cx);
                    }
                }
                if active {
                    self.watch_input(cx);
                }
                return;
            }
            Change::ViewSiteDataCleared { origin, success } if active && origin == self.tab().origin() => {
                self.status = if success { tr("Browser cleared this site’s data.") } else { tr("Browser couldn’t clear all site data.") }.into();
                cx.invalidate();
            }
            Change::ViewRequestDisplay { ticket, origin } => {
                if active && self.showing_page() && cx.is_window_active() && self.may_share(&origin) {
                    self.ask(Question::Display(ticket, origin), cx);
                } else {
                    let _ = self.tabs[i].post(&self.profile, ticket, Action::StopDisplay);
                }
            }
            Change::ViewDisplayState { ticket, sharing, window } => {
                if active && self.prompt.as_ref().is_some_and(|p| matches!(p.question, Question::Display(t, _) if t == ticket)) {
                    self.dismiss_prompt(cx);
                }
                let tab = &mut self.tabs[i];
                if tab.capture.display.as_ref().is_some_and(|s| s.ticket == ticket) {
                    if !sharing {
                        tab.capture.display = None;
                        tab.capture.publish(tab.id, &tab.state);
                    } else if tab.capture.display.as_ref().and_then(|s| s.window) != Some(window) {
                        tab.stop_display(&self.profile);
                    }
                } else if sharing {
                    let _ = tab.post(&self.profile, ticket, Action::StopDisplay);
                }
            }
            Change::ViewReadClipboard { answer_id, origin } => {
                if active && !crate::preferences::options().blocks.clipboard && self.showing_page() && cx.is_window_active() && !crate::capture::locked() && !self.tab().origin().is_empty() {
                    if origin.is_empty() {
                        self.paste(answer_id, cx);
                    } else {
                        let frame = (origin != self.tab().origin()).then_some(origin);
                        self.ask(Question::Clipboard(answer_id, frame), cx);
                    }
                } else {
                    let _ = self.tabs[i].post(&self.profile, answer_id, Action::Clipboard { text: String::new() });
                }
            }
            Change::ViewWriteClipboard { text } | Change::ViewSelectedText { text: Some(text), .. }
                if active && !self.tab().state.sensitive && !crate::preferences::options().blocks.clipboard && self.showing_page() && cx.is_window_active() && !crate::capture::locked() =>
            {
                clipboard::write(ClipboardItem::new_string(text));
            }
            Change::ViewFindInPage { current_match_index, total_match_count } if active && self.finding => {
                self.matches = total_match_count.map(|n| (current_match_index.saturating_add(1).min(n), n));
            }
            Change::ViewRequestBeforeUnload { answer_id, .. } => {
                if active {
                    self.ask(Question::BeforeUnload(answer_id), cx);
                } else {
                    let _ = self.tabs[i].post(&self.profile, answer_id, Action::Answer { accepted: false });
                }
            }
            Change::ViewRequestExternalUrlConfirmation { answer_id } => {
                let _ = self.tabs[i].post(&self.profile, answer_id, Action::Answer { accepted: false });
            }
            Change::Permission { answer, name, origin, requester, subframe, devices, notice, synthetic } => {
                if active
                    && self.showing_page()
                    && self.prompt.is_none()
                    && !crate::capture::locked()
                    && cx.is_window_active()
                    && origin == self.tab().origin()
                    && !origin.is_empty()
                    && !crate::preferences::blocked(&name)
                    && (name != "notifications" || (!self.profile.private && !self.profile.agent))
                    && (notice || matches!(name.as_str(), "camera" | "microphone" | "geolocation" | "notifications"))
                {
                    let frame = (subframe || (!requester.is_empty() && requester != origin)).then_some(requester);
                    self.ask(Question::Permission { answer, name, origin, frame, devices, notice, synthetic }, cx);
                } else {
                    let _ = self.tabs[i].post(&self.profile, answer, Action::Permission { decision: Decision::Cancel, device: None });
                }
            }
            Change::ViewCancelPermissionPrompt { answer } if active => {
                if self.prompt.as_ref().is_some_and(|p| matches!(p.question, Question::Permission { answer: current, .. } if current == answer)) {
                    self.dismiss_prompt(cx);
                }
            }
            Change::ViewRequestPrint => {
                if active && self.showing_page() && cx.is_window_active() && !self.profile.agent {
                    self.open_print(cx);
                }
            }
            Change::ViewRequestAlert { message } => {
                if active && self.showing_page() {
                    self.ask(Question::Alert(message), cx);
                } else {
                    let _ = self.tabs[i].post(&self.profile, next_id(), Action::AlertClosed);
                }
            }
            Change::ViewRequestConfirm { message } => {
                if active && self.showing_page() {
                    self.ask(Question::Confirm(message), cx);
                } else {
                    let _ = self.tabs[i].post(&self.profile, next_id(), Action::ConfirmClosed { accepted: false });
                }
            }
            Change::ViewRequestPrompt { message, default_value } => {
                if active && self.showing_page() {
                    self.ask(Question::Prompt(message, default_value), cx);
                } else {
                    let _ = self.tabs[i].post(&self.profile, next_id(), Action::PromptClosed { response: None });
                }
            }
            Change::ViewActivateTab => self.select(i, cx),
            Change::ViewClose => self.remove(i, false, cx),
            Change::ViewShowForClose { request_id } => self.show_for_close(i, request_id, cx),
            Change::ViewClosePreflightFinished { request_id, may_close } => self.checked_close(i, request_id, may_close, cx),
            Change::ViewDiscard => {
                let tab = &mut self.tabs[i];
                if tab.protect().is_some() {
                    let _ = tab.post(&self.profile, next_id(), Action::DeclineDiscard);
                } else {
                    tab.change_life(&self.profile, true);
                }
            }
            Change::Lifecycle { request, sleeping, discard, blockers } => {
                let tab = &mut self.tabs[i];
                if request == 0 {
                    if tab.hidden.is_none() {
                        return;
                    }
                    if blockers == 0 && tab.life == Life::Sleeping {
                        tab.life = Life::Throttled;
                        tab.hidden = Some(std::time::Instant::now());
                    } else if tab.blocked.is_some() && tab.blocked == Blocker::pending(blockers) {
                        tab.blocked = None;
                    } else {
                        return;
                    }
                    self.reschedule(cx);
                    cx.invalidate();
                    return;
                }
                if tab.transition != Some(request) {
                    return;
                }
                tab.transition = None;
                if discard && tab.hidden.is_some() && blockers == 0 {
                    tab.retire(&self.profile);
                    tab.life = Life::Discarded;
                } else if sleeping && tab.hidden.is_some() && blockers == 0 {
                    tab.life = Life::Sleeping;
                } else if blockers & (1 << 13) != 0 {
                    tab.draft = true;
                } else {
                    tab.blocked = Blocker::pending(blockers).or(Some(Blocker::Busy));
                }
            }
            Change::Fallback => {
                self.tabs[i].bitmap = true;
                self.profile.gpu.store(false, Ordering::Release);
                if active {
                    self.clear_surface(cx);
                }
            }
            Change::Clear if active => self.clear_surface(cx),
            Change::Error { message } => {
                self.tabs[i].error = Some(crate::tabs::PageError::Failed(message));
                if active {
                    self.clear_surface(cx);
                }
            }
            Change::ViewWebContentCrashed => {
                self.tabs[i].stop_display(&self.profile);
                let tab = &mut self.tabs[i];
                tab.hung = false;
                tab.error.get_or_insert_with(|| crate::tabs::PageError::Failed(tr("The process showing this page stopped.").into()));
                tab.awaiting.clear();
                if active {
                    self.cancel_upload(cx);
                    self.clear_surface(cx);
                    self.dismiss_prompt(cx);
                    self.watch_input(cx);
                }
                if let Some(request) = self.checking_close(i) {
                    self.checked_close(i, request, true, cx);
                }
            }
            _ => return,
        }
        self.reschedule(cx);
        cx.invalidate();
    }
}

impl crate::Page {
    fn caret(&self, cx: &mut Cx<Browser>, x: i32, y: i32, w: i32, h: i32) {
        let Some(viewport) = self.viewport else { return };
        let to_points = |v: i32| px(v as f32 / viewport.scale as f32);
        let origin = self.origin() + point(to_points(x), to_points(y));
        cx.set_ime_position(Bounds::new(origin, size(to_points(w.max(1)), to_points(h.max(1)))));
    }
}
