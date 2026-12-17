//! One settings subscription serves both profiles and all windows.
//! Changed privacy rules apply to requests that are already on screen.

use crate::{AppEvent, Browser, app, next_id, prompt::Question};
use olo_browser_engine::Action;
use olo_kit::{Cx, settings};
use olo_protocol::browser::{Blocks, BrowserSettings, Search};
use std::sync::{LazyLock, RwLock};

static OPTIONS: LazyLock<RwLock<BrowserSettings>> = LazyLock::new(|| {
    RwLock::new(BrowserSettings {
        accounts: false,
        save_logins: false,
        visits: false,
        blocks: Blocks { camera: true, microphone: true, display: true, clipboard: true, notifications: true, location: true },
        ..BrowserSettings::default()
    })
});

pub fn listen() {
    // Until app_server answers, keep device requests and login offers closed.
    settings::watch(|settings| {
        let mut current = OPTIONS.write().unwrap();
        if *current != settings.browser {
            *current = settings.browser;
            drop(current);
            app(AppEvent::Preferences);
        }
    });
}

pub fn options() -> BrowserSettings {
    *OPTIONS.read().unwrap()
}

pub fn search_url(text: &str) -> String {
    let base = match options().search {
        Search::DuckDuckGo => "https://duckduckgo.com/",
        Search::Google => "https://www.google.com/search",
        Search::Bing => "https://www.bing.com/search",
        Search::Brave => "https://search.brave.com/search",
    };
    let mut url = url::Url::parse(base).unwrap();
    url.query_pairs_mut().append_pair("q", text);
    url.into()
}

pub fn blocked(name: &str) -> bool {
    let b = options().blocks;
    match name {
        "camera" => b.camera,
        "microphone" => b.microphone,
        "geolocation" => b.location,
        "notifications" => b.notifications,
        "clipboard-read" | "clipboard-write" => b.clipboard,
        "display-capture" => b.display,
        _ => true,
    }
}

impl Browser {
    pub fn preferences_changed(&mut self, cx: &mut Cx<Self>) {
        let settings = options();
        if self.prompt.as_ref().is_some_and(|p| match &p.question {
            Question::Permission { name, .. } => blocked(name),
            Question::Display(..) => settings.blocks.display,
            Question::Clipboard(..) => settings.blocks.clipboard,
            _ => false,
        }) {
            self.dismiss_prompt(cx);
        }
        if !settings.accounts {
            self.end_passwords(cx);
        }
        for tab in &mut self.tabs {
            if settings.blocks.display {
                tab.stop_display(&self.profile);
            }
            if !settings.save_logins {
                tab.login.clear_offer(cx);
            }
            for grant in &tab.state.permissions {
                if grant.live && blocked(&grant.name) {
                    let _ = tab.post(&self.profile, next_id(), Action::RevokePermission { origin: tab.origin(), name: grant.name.clone() });
                }
            }
        }
        self.suggestion = 0;
        self.reschedule(cx);
        cx.invalidate();
    }
}
