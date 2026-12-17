//! Ask for a visible setup image on load or after a user action.
//! Passwords reads it and asks before saving. Browser keeps no picture.

use super::{AVAILABLE, Browser, Client, Msg, next_id};
use olo_browser_engine::Action;
use olo_keychain::Request;
use olo_kit::{Cx, TimerId, agent};
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

#[derive(Default)]
pub(super) struct Scan {
    timer: Option<TimerId>,
    request: Option<u64>,
    client: Option<Client>,
    last: Option<Instant>,
    protect: bool,
}

impl Scan {
    pub(super) fn protected(&self) -> bool {
        self.protect
    }

    pub(super) fn reset(&mut self, cx: &mut Cx<Browser>) {
        if let Some(timer) = self.timer.take() {
            cx.cancel(timer);
        }
        self.request = None;
        self.protect = false;
        if let Some(client) = self.client.take() {
            client.cancel();
        }
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        if let Some(client) = &self.client {
            client.cancel();
        }
    }
}

impl Browser {
    fn may_scan(&self, cx: &Cx<Self>) -> bool {
        !self.profile.agent
            && !self.profile.private
            && !agent::invoking()
            && self.showing_page()
            && cx.is_window_active()
            && crate::preferences::options().accounts
            && !crate::capture::locked()
            && *AVAILABLE
    }

    pub fn scan_after_action(&mut self, load: bool, cx: &mut Cx<Self>) {
        if !self.may_scan(cx) || self.tab().state.loading {
            return;
        }
        let tab = self.tab().id;
        let generation = self.tab().generation;
        let scan = &mut self.tab_mut().login.scan;
        if scan.client.is_some() || scan.timer.is_some() {
            return;
        }
        let delay = Duration::from_millis(if load { 350 } else { 900 });
        let delay = scan.last.map_or(delay, |at| delay.max(Duration::from_secs(5).saturating_sub(at.elapsed())));
        scan.timer = Some(cx.after_do(delay, move |v, cx| {
            if v.tab().id != tab || v.tab().generation != generation {
                return;
            }
            v.tab_mut().login.scan.timer = None;
            if !v.may_scan(cx) || v.tab().state.loading {
                return;
            }
            let request = next_id();
            let scan = &mut v.tab_mut().login.scan;
            scan.last = Some(Instant::now());
            scan.request = Some(request);
            let _ = v.tab().post(&v.profile, request, Action::ScanOtpSetup);
        }));
    }

    pub fn otp_image(&mut self, id: u64, origin: String, mut image: Zeroizing<String>, cx: &mut Cx<Self>) {
        if !self.may_scan(cx)
            || self.tab().login.scan.request != Some(id)
            || self.tab().state.loading
            || origin.is_empty()
            || self.tab().origin() != origin
            || image.is_empty()
            || image.len() > 2 * 1024 * 1024
        {
            return;
        }
        let title = crate::session::clean_title(&self.tab().label());
        let client = Client::default();
        let scan = &mut self.tab_mut().login.scan;
        if scan.client.is_some() {
            return;
        }
        scan.protect = true;
        scan.client = Some(client.clone());
        self.sync_protection(cx);
        cx.work(
            move || {
                let mut request = Request::OtpScan { url: origin, title, image: std::mem::take(&mut *image) };
                let _ = client.call(&request);
                if let Request::OtpScan { image, .. } = &mut request {
                    image.zeroize();
                }
                id
            },
            Msg::Scanned,
        );
    }
    pub fn scan_finished(&mut self, id: u64) {
        let scan = &mut self.tab_mut().login.scan;
        if scan.request == Some(id) {
            scan.request = None;
            scan.client = None;
        }
    }
}
