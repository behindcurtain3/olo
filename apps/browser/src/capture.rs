//! A tab owns a tray item while it shares a device, screen or location.
//! Deskbar sees the device kind and a Stop action, even for a private
//! call. The page title, site and device IDs stay in Browser.

use super::{AppEvent, Browser, app, next_id, prompt::Question};
use olo_browser_engine::{Action, Identity, PageState};
use olo_kit::{Cx, words::tr};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use zbus::blocking::{Connection, Proxy, connection::Builder};

static LOCKED: AtomicBool = AtomicBool::new(false);

pub fn locked() -> bool {
    LOCKED.load(Ordering::Acquire)
}

pub fn watch_lock() {
    olo_kit::settings::watch_power(|power| {
        if !LOCKED.swap(power.locked, Ordering::AcqRel) && power.locked {
            app(AppEvent::StopCapture(None));
        }
    });
}

struct Tray {
    tab: u64,
    camera: bool,
    microphone: bool,
    location: bool,
    display: Option<bool>,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Tray {
    #[zbus(property)]
    fn category(&self) -> &str {
        "Hardware"
    }

    #[zbus(property)]
    fn id(&self) -> String {
        format!("olo-browser-call-{}", self.tab)
    }

    #[zbus(property)]
    fn title(&self) -> String {
        let mut uses = Vec::new();
        let sharing = self.display.map(|window| olo_kit::tr!("{}. Click to stop.", if window { tr("Sharing a window") } else { tr("Sharing a screen") }));
        if let Some(label) = &sharing {
            uses.push(label.as_str());
        }
        if self.location {
            uses.push(tr("Sharing location. Click to stop."));
        }
        if self.camera || self.microphone {
            uses.push(match (self.camera, self.microphone) {
                (true, true) => tr("Browser is using the camera and microphone. Click to stop both."),
                (true, false) => tr("Browser is using the camera. Click to stop it."),
                _ => tr("Browser is using the microphone. Click to stop it."),
            });
        }
        uses.join(" ")
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        if self.display.is_some() {
            "video-display"
        } else if self.camera {
            "camera-web"
        } else if self.microphone {
            "audio-input-microphone"
        } else {
            "find-location"
        }
    }

    fn activate(&self, _x: i32, _y: i32) {
        app(AppEvent::StopCapture(Some(self.tab)));
    }

    fn context_menu(&self, x: i32, y: i32) {
        self.activate(x, y);
    }
}

impl Tray {
    fn publish(self) -> zbus::Result<Connection> {
        let bus = Builder::session()?.serve_at("/StatusNotifierItem", self)?.build()?;
        let watcher = Proxy::new(&bus, "org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher", "org.kde.StatusNotifierWatcher")?;
        watcher.call::<_, _, ()>("RegisterStatusNotifierItem", &("/StatusNotifierItem",))?;
        drop(watcher);
        Ok(bus)
    }
}

#[derive(Default)]
pub struct Capture {
    control: Option<mpsc::Sender<Tray>>,
    pub display: Option<crate::share::Share>,
    pub camera: Option<String>,
    pub microphone: Option<String>,
}

impl Capture {
    pub fn update(&mut self, id: Identity, old: &PageState, page: &PageState) {
        if old.camera == page.camera && old.microphone == page.microphone && old.location == page.location {
            return;
        }
        if old.camera && !page.camera {
            self.camera = None;
        }
        if old.microphone && !page.microphone {
            self.microphone = None;
        }
        self.publish(id, page);
    }

    pub fn publish(&mut self, id: Identity, page: &PageState) {
        let display = self.display.as_ref().and_then(|share| share.window);
        if !page.camera && !page.microphone && !page.location && display.is_none() {
            self.control = None;
            return;
        }
        if locked() {
            app(AppEvent::StopCapture(Some(id.tab)));
        }
        if self.control.is_none() {
            let (tx, rx) = mpsc::channel::<Tray>();
            let worker = std::thread::Builder::new().name("Browser capture".into()).spawn(move || {
                let mut item = None;
                while let Ok(update) = rx.recv() {
                    drop(item.take());
                    item = update.publish().ok();
                }
            });
            if worker.is_ok() {
                self.control = Some(tx);
            }
        }
        if let Some(control) = &self.control {
            let _ = control.send(Tray { tab: id.tab, display, camera: page.camera, microphone: page.microphone, location: page.location });
        }
    }
}

impl Browser {
    pub fn stop_capture(&mut self, target: Option<u64>, cx: &mut Cx<Self>) {
        if target.is_none() && self.prompt.as_ref().is_some_and(|p| matches!(p.question, Question::Permission { .. } | Question::Clipboard(..) | Question::Display(..))) {
            self.dismiss_prompt(cx);
        }
        for tab in &mut self.tabs {
            if target.is_some_and(|id| id != tab.id.tab) {
                continue;
            }
            tab.stop_display(&self.profile);
            let origin = tab.origin();
            if origin.is_empty() {
                continue;
            }
            for (name, active) in [("camera", tab.state.camera), ("microphone", tab.state.microphone), ("geolocation", tab.state.location)] {
                if active || tab.state.permissions.iter().any(|p| p.live && p.name == name) {
                    let _ = tab.post(&self.profile, next_id(), Action::RevokePermission { origin: origin.clone(), name: name.into() });
                }
            }
        }
        self.reschedule(cx);
        cx.invalidate();
    }
}
