//! Element fullscreen belongs to a page. Window fullscreen belongs to
//! app_server and can predate the page's request.

use super::{Browser, Cx, Identity, TimerId, next_id};
use olo_browser_engine::{Action, FullscreenReply};
use std::time::Duration;

#[derive(Clone, Copy)]
pub enum Mode {
    Menu { page: Identity, document: u64, timer: TimerId },
    Entering(Identity, TimerId),
    Showing { page: Identity, restore: bool },
    // Escape can arrive before the window configuration it cancels.
    Cancelled(TimerId),
    Restoring(TimerId),
}

impl Browser {
    pub fn expanded(&self) -> bool {
        matches!(self.fullscreen, Some(Mode::Showing { .. }))
    }

    fn fullscreen_reply(&self, page: Identity, response: FullscreenReply) {
        if let Some(tab) = self.tabs.iter().find(|t| t.id == page && t.requested) {
            let _ = tab.post(&self.profile, next_id(), Action::Fullscreen { response });
        }
    }

    fn can_expand(&self, id: Identity) -> bool {
        self.tab().id == id && self.showing_page() && !self.editing && self.closing.is_none() && !self.profile.agent
    }

    pub fn expand_video(&mut self, cx: &mut Cx<Self>) {
        // The popup can still have the keyboard when it sends the command.
        // Wait for the window to regain focus, but forget the choice if
        // the user goes elsewhere or the document changes.
        if self.fullscreen.is_some() || !self.can_expand(self.tab().id) {
            return;
        }
        let timer = cx.after_do(Duration::from_secs(1), |v, _| {
            if matches!(v.fullscreen, Some(Mode::Menu { .. })) {
                v.fullscreen = None;
            }
        });
        self.fullscreen = Some(Mode::Menu { page: self.tab().id, document: self.tab().generation, timer });
        cx.invalidate();
    }

    pub fn enter_fullscreen(&mut self, page: Identity, cx: &mut Cx<Self>) {
        // WebContentPage also checks and consumes the user's activation.
        if !self.can_expand(page) || !cx.is_window_active() {
            self.fullscreen_reply(page, FullscreenReply::Deny);
            return;
        }
        match self.fullscreen {
            Some(Mode::Showing { page: owner, .. }) if owner == page => self.fullscreen_reply(page, FullscreenReply::Accept),
            Some(Mode::Entering(owner, _)) if owner == page => {}
            Some(_) => self.fullscreen_reply(page, FullscreenReply::Deny),
            None if cx.is_fullscreen() => {
                self.fullscreen = Some(Mode::Showing { page, restore: false });
                self.fullscreen_reply(page, FullscreenReply::Accept);
            }
            None => {
                let timer = cx.after_do(Duration::from_secs(3), |v, cx| {
                    if let Some(Mode::Entering(page, _)) = v.fullscreen.take() {
                        v.fullscreen_reply(page, FullscreenReply::Deny);
                    }
                    cx.invalidate();
                });
                self.fullscreen = Some(Mode::Entering(page, timer));
                cx.toggle_fullscreen();
            }
        }
        cx.invalidate();
    }

    pub fn sync_fullscreen(&mut self, cx: &mut Cx<Self>) {
        let Some(mode) = self.fullscreen else { return };
        let full = cx.is_fullscreen();
        match mode {
            Mode::Menu { page, document, timer } => {
                let current = self.can_expand(page) && self.tab().generation == document;
                if current && !cx.is_window_active() {
                    return;
                }
                cx.cancel(timer);
                self.fullscreen = None;
                if current {
                    self.action(Action::Focus { focused: true }, cx);
                    self.action(Action::MediaControl { control: 6 }, cx);
                }
            }
            Mode::Entering(page, _) if !self.can_expand(page) || !cx.is_window_active() => {
                self.exit_fullscreen(None, cx);
            }
            Mode::Entering(page, timer) if full => {
                cx.cancel(timer);
                self.fullscreen = Some(Mode::Showing { page, restore: true });
                self.fullscreen_reply(page, FullscreenReply::Accept);
            }
            Mode::Showing { page, .. } if !full || !self.can_expand(page) => {
                self.exit_fullscreen(None, cx);
            }
            Mode::Cancelled(timer) if full => {
                cx.toggle_fullscreen();
                self.fullscreen = Some(Mode::Restoring(timer));
            }
            Mode::Restoring(timer) if !full => {
                cx.cancel(timer);
                self.fullscreen = None;
            }
            _ => {}
        }
    }

    // Only the owning page can end its session. Browser can always
    // leave, including when the page never responds to Escape.
    pub fn exit_fullscreen(&mut self, requester: Option<Identity>, cx: &mut Cx<Self>) -> bool {
        let restore = match self.fullscreen {
            Some(Mode::Menu { timer, .. }) if requester.is_none() => {
                cx.cancel(timer);
                false
            }
            Some(Mode::Entering(page, timer)) if requester.is_none_or(|id| id == page) => {
                self.fullscreen_reply(page, FullscreenReply::Deny);
                if !cx.is_fullscreen() {
                    self.fullscreen = Some(Mode::Cancelled(timer));
                    return true;
                }
                cx.cancel(timer);
                true
            }
            Some(Mode::Showing { page, restore }) if requester.is_none_or(|id| id == page) => {
                self.fullscreen_reply(page, if requester.is_none() { FullscreenReply::Exit } else { FullscreenReply::Left });
                restore
            }
            _ => return false,
        };
        self.fullscreen = if restore && cx.is_fullscreen() {
            cx.toggle_fullscreen();
            Some(Mode::Restoring(cx.after_do(Duration::from_secs(3), |v, _| v.fullscreen = None)))
        } else {
            None
        };
        cx.invalidate();
        true
    }
}
