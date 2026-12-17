//! Browser applies these choices to open windows. Only a site prompt in
//! Browser can grant access. A block here also ends an existing grant.

use crate::form::Ui;
use olo_protocol::Settings;
use olo_protocol::browser::{Search, Sleep};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Tabs,
    Privacy,
    Permissions,
    Downloads,
}

impl Page {
    pub fn ui(self, ui: &mut Ui) {
        let b = ui.s.browser;
        match self {
            Self::General => ui.bbox("Address Bar", |ui| {
                ui.choose("browser-provider", &Search::ALL.map(|p| (p, p.name())), &b.search, |f| f.label("Search provider"), |s, p| s.browser.search = p);
                ui.note("Browser sends what you type to this provider only when you choose Search.");
                ui.check_wrapped("Suggest tabs, bookmarks and history as I type", b.local_suggestions, |s, on| s.browser.local_suggestions = on);
            }),
            Self::Tabs => ui.bbox("Inactive Tabs", |ui| {
                let times = [(Sleep::OneMinute, "1 minute"), (Sleep::FiveMinutes, "5 minutes"), (Sleep::FifteenMinutes, "15 minutes")];
                ui.choose("browser-sleep", &times, &b.sleep, |f| f.label("Put tabs to sleep after"), |s, time| s.browser.sleep = time);
                ui.note("Tabs with sound, a camera or unsaved changes stay awake. You can also choose Keep Awake from the Tabs menu.");
                ui.check_wrapped("Free memory after 20 minutes in the background", b.release_sleepers, |s, on| s.browser.release_sleepers = on);
                ui.note("Browser reloads these pages when you return. If memory runs low, it can free sleeping tabs sooner.");
            }),
            Self::Privacy => {
                ui.bbox("History", |ui| {
                    ui.check_wrapped("Add pages I visit to History", b.visits, |s, on| s.browser.visits = on);
                    ui.note("Open tabs stay in your session. Private windows leave no history or session.");
                });
                ui.bbox("Olo Passwords", |ui| {
                    ui.check_wrapped("Offer saved logins and verification codes", b.accounts, |s, on| s.browser.accounts = on);
                    ui.check_wrapped("Ask to save or update passwords", b.save_logins, |s, on| s.browser.save_logins = on);
                });
            }
            Self::Permissions => ui.bbox("Block on All Sites", |ui| {
                ui.check("Camera", b.blocks.camera, |s, on| s.browser.blocks.camera = on);
                ui.check("Microphone", b.blocks.microphone, |s, on| s.browser.blocks.microphone = on);
                ui.check("Location", b.blocks.location, |s, on| s.browser.blocks.location = on);
                ui.check("Notifications", b.blocks.notifications, |s, on| s.browser.blocks.notifications = on);
                ui.check("Clipboard access", b.blocks.clipboard, |s, on| s.browser.blocks.clipboard = on);
                ui.check("Screen sharing", b.blocks.display, |s, on| s.browser.blocks.display = on);
                ui.note("Clearing a block lets sites ask for permission. To change one site’s access, open Site Permissions in Browser.");
            }),
            Self::Downloads => ui.bbox("Downloads", |ui| {
                ui.note("Browser asks where to save each file. The file panel starts in your Downloads folder.");
                ui.check_wrapped("Show Downloads when a transfer starts", b.show_downloads, |s, on| s.browser.show_downloads = on);
                ui.check_wrapped("Notify me when a download finishes", b.download_notifications, |s, on| s.browser.download_notifications = on);
            }),
        }
    }

    pub fn reset(self, settings: &mut Settings, from: &Settings) {
        let b = &mut settings.browser;
        let old = from.browser;
        match self {
            Self::General => {
                b.search = old.search;
                b.local_suggestions = old.local_suggestions;
            }
            Self::Tabs => {
                b.sleep = old.sleep;
                b.release_sleepers = old.release_sleepers;
            }
            Self::Privacy => {
                b.visits = old.visits;
                b.accounts = old.accounts;
                b.save_logins = old.save_logins;
            }
            Self::Permissions => b.blocks = old.blocks,
            Self::Downloads => {
                b.show_downloads = old.show_downloads;
                b.download_notifications = old.download_notifications;
            }
        }
    }
}
