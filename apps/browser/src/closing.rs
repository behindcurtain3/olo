//! Keep all the tabs until the last page agrees to close. LibWeb only
//! offers a beforeunload prompt for a visible document.

use crate::{Action, AppEvent, Browser, Identity, Msg, app, next_id, prompt::Question};
use olo_kit::{Cx, TimerId, files, words};
use std::{io::ErrorKind, sync::Arc};

#[derive(Clone, Default)]
pub struct Exit {
    quit: bool,
    profile: u64,
    approved: Arc<[u64]>,
}

pub enum DownloadCheck {
    BeforeQuit(Exit),
    LastWindow(Exit),
}

impl DownloadCheck {
    // The prompt covers only the transfers present at the request. A
    // later download needs its own decision before the last window goes.
    pub fn progress(&self, list: &crate::downloads::List) -> (String, Option<&'static str>) {
        let (Self::BeforeQuit(exit) | Self::LastWindow(exit)) = self;
        let mut count = 0;
        let mut received = 0u64;
        let mut total = Some(0u64);
        for item in exit.approved.iter().filter_map(|id| list.get(id)).filter(|d| d.status <= 1) {
            count += 1;
            received = received.saturating_add(item.received);
            total = total.zip(item.total).and_then(|(sum, len)| sum.checked_add(len));
        }
        if count == 0 {
            let outcome = if let [id] = &*exit.approved {
                match list.get(id).map(|d| d.status) {
                    Some(2) => words::tr("Download complete"),
                    Some(3) => words::tr("Cancelled"),
                    Some(_) => words::tr("Download failed"),
                    None => words::tr("Stopped"),
                }
            } else {
                words::tr("These files are no longer downloading.")
            };
            return (words::count(exit.approved.len() as u64, "1 file", "{n} files"), Some(outcome));
        }
        let mut text = format!("{} · {}", words::count(count, "1 file", "{n} files"), files::format_size(received));
        if let Some(size) = total.filter(|&size| size > 0) {
            text.push_str(&format!(" / {}", files::format_size(size)));
        }
        (text, None)
    }
}

pub struct Closing {
    pub exit: Option<Exit>,
    targets: Vec<Identity>,
    first: Identity,
    next: usize,
    request: u64,
    showing: bool,
    timeout: Option<TimerId>,
}

impl Browser {
    // An alert, confirm or prompt blocks the page's event loop. Answer
    // it before asking that page whether it can close.
    fn prepare_close(&mut self, cx: &mut Cx<Self>) -> bool {
        if self.closing.is_some() || matches!(self.prompt.as_ref().map(|p| &p.question), Some(Question::QuitDownloads(_))) {
            return false;
        }
        self.dismiss_prompt(cx);
        true
    }

    pub fn quit(&mut self, cx: &mut Cx<Self>) {
        if !self.prepare_close(cx) {
            return;
        }
        let pending = self.profile.pending_downloads();
        let exit = Exit { quit: true, profile: self.profile.number, approved: pending.into() };
        // Ask in the window where Quit was chosen, before closing any
        // other windows. The transfers keep running during page checks.
        if exit.approved.is_empty() {
            app(AppEvent::Quit(exit));
        } else {
            self.ask(Question::QuitDownloads(DownloadCheck::BeforeQuit(exit)), cx);
        }
    }

    pub fn approve_stop(&mut self, check: DownloadCheck, cx: &mut Cx<Self>) {
        match check {
            DownloadCheck::BeforeQuit(exit) => app(AppEvent::Quit(exit)),
            DownloadCheck::LastWindow(exit) => self.finish_exit(exit, cx),
        }
    }

    pub fn finish_exit(&mut self, exit: Exit, cx: &mut Cx<Self>) {
        let approved = if exit.profile == self.profile.number { exit.approved.as_ref() } else { &[] };
        if let Err(pending) = self.profile.finish_window(self.id, approved) {
            let current = Exit { quit: exit.quit, profile: self.profile.number, approved: pending.into() };
            self.ask(Question::QuitDownloads(DownloadCheck::LastWindow(current)), cx);
            if !cx.is_window_active() {
                cx.activate_window();
            }
        } else {
            self.quitting = exit.quit;
            cx.close_window();
        }
    }

    pub fn begin_close(&mut self, exit: Exit, cx: &mut Cx<Self>) {
        let mut targets = vec![self.tab().id];
        targets.extend(self.tabs.iter().filter(|t| t.id != self.tab().id).map(|t| t.id));
        self.start_close(targets, Some(exit), cx);
    }

    pub fn close_tab(&mut self, i: usize, cx: &mut Cx<Self>) {
        let Some(tab) = self.tabs.get(i) else { return };
        if self.tabs.len() == 1 {
            cx.send(Msg::CloseWindow);
        } else {
            self.start_close(vec![tab.id], None, cx);
        }
    }

    pub fn close_others(&mut self, cx: &mut Cx<Self>) {
        let targets = self.tabs.iter().filter(|t| !t.record.pinned && t.id != self.tab().id).map(|t| t.id).collect();
        self.start_close(targets, None, cx);
    }

    fn start_close(&mut self, targets: Vec<Identity>, exit: Option<Exit>, cx: &mut Cx<Self>) {
        if self.prepare_close(cx) {
            self.continue_close(Closing { exit, targets, first: self.tab().id, next: 0, request: 0, showing: false, timeout: None }, cx);
        }
    }

    fn continue_close(&mut self, mut batch: Closing, cx: &mut Cx<Self>) {
        while let Some(&id) = batch.targets.get(batch.next) {
            let Some(i) = self.tabs.iter().position(|tab| tab.id == id) else { return };
            let tab = &self.tabs[i];
            // There is nothing to ask until a view has opened. Destroy
            // withdraws a queued navigation if the engine is still starting.
            if tab.requested && tab.view != 0 && tab.error.is_none() && !tab.hung {
                let request = next_id();
                match tab.post(&self.profile, request, Action::CheckClose) {
                    Ok(()) => {
                        batch.request = request;
                        batch.showing = false;
                        self.closing = Some(batch);
                        self.time_close(cx);
                        return;
                    }
                    Err(e) if matches!(e.kind(), ErrorKind::NotConnected | ErrorKind::BrokenPipe) => {}
                    Err(_) => return self.stalled_close(i, cx),
                }
            }
            batch.next += 1;
        }

        if let Some(exit) = batch.exit {
            self.finish_exit(exit, cx);
            return;
        }
        // Close Other Tabs can have switched away from the tab to keep.
        if !batch.targets.contains(&batch.first)
            && let Some(i) = self.tabs.iter().position(|t| t.id == batch.first)
        {
            self.select(i, cx);
        }
        for id in batch.targets.into_iter().rev() {
            if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
                self.remove(i, false, cx);
            }
        }
    }

    fn stalled_close(&mut self, i: usize, cx: &mut Cx<Self>) {
        self.select(i, cx);
        self.stalled(cx);
    }

    // A person can take as long as they need to answer. Start the
    // response deadline again once their decision reaches the page.
    pub fn time_close(&mut self, cx: &mut Cx<Self>) {
        let Some(batch) = &mut self.closing else { return };
        if let Some(timer) = batch.timeout.take() {
            cx.cancel(timer);
        }
        let request = batch.request;
        batch.timeout = Some(cx.after_do(crate::PAGE_TIMEOUT, move |v, cx| {
            if !matches!(v.prompt.as_ref().map(|p| &p.question), Some(Question::BeforeUnload(_)))
                && let Some(batch) = v.take_close(request, cx)
                && !batch.showing
                && let Some(index) = v.tabs.iter().position(|tab| tab.id == batch.targets[batch.next])
            {
                v.stalled_close(index, cx);
            }
        }));
    }

    fn take_close(&mut self, request: u64, cx: &mut Cx<Self>) -> Option<Closing> {
        let mut batch = self.closing.take_if(|batch| batch.request == request)?;
        if let Some(timer) = batch.timeout.take() {
            cx.cancel(timer);
        }
        Some(batch)
    }

    pub fn cancel_close(&mut self, cx: &mut Cx<Self>) {
        if let Some(timer) = self.closing.take().and_then(|batch| batch.timeout) {
            cx.cancel(timer);
        }
    }

    pub fn checking_close(&self, i: usize) -> Option<u64> {
        self.closing.as_ref().filter(|batch| batch.targets[batch.next] == self.tabs[i].id).map(|batch| batch.request)
    }

    pub fn show_for_close(&mut self, i: usize, request: u64, cx: &mut Cx<Self>) {
        if self.checking_close(i) != Some(request) {
            return;
        }
        let Some(mut batch) = self.take_close(request, cx) else { return };
        let already_visible = i == self.selected && self.tab().hidden.is_none();
        self.select(i, cx);
        self.dismiss_prompt(cx);
        self.show_panel(None, cx);
        if !self.shown {
            batch.showing = true;
            self.closing = Some(batch);
            self.time_close(cx);
            cx.activate_window();
        } else {
            if self.tab().hidden.is_some() {
                self.tabs[i].visibility(&self.profile, true);
            }
            // Reassert visibility if the engine missed the earlier update.
            if already_visible && self.tab().post(&self.profile, next_id(), Action::Visibility { visible: true }).is_err() {
                return self.stalled_close(i, cx);
            }
            self.continue_close(batch, cx);
        }
    }

    pub fn resume_close(&mut self, cx: &mut Cx<Self>) {
        if let Some(batch) = &self.closing
            && batch.showing
        {
            self.show_for_close(self.selected, batch.request, cx);
        }
    }

    pub fn checked_close(&mut self, i: usize, request: u64, may_close: bool, cx: &mut Cx<Self>) {
        if self.checking_close(i) == Some(request)
            && let Some(mut batch) = self.take_close(request, cx)
            && may_close
        {
            batch.next += 1;
            self.continue_close(batch, cx);
        }
    }
}
