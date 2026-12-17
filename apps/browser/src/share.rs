//! A share belongs to one document and one desktop portal session.
//! Only the capture service receives the PipeWire socket for the chosen node.
//! Closing the tab cancels an open picker as well as a running stream.

use crate::{Browser, Msg, capture, preferences, profile::Profile, tabs::Tab};
use async_channel::{Receiver, Sender};
use async_io::Timer;
use futures_lite::{StreamExt, future};
use olo_browser_engine::{Action, Identity};
use olo_kit::{Cx, Messenger, words::tr};
use std::{collections::HashMap, os::fd::OwnedFd, time::Duration};
use zbus::{
    Connection, Proxy,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

const PATH: &str = "/org/freedesktop/portal/desktop";
const SCREENCAST: &str = "org.freedesktop.portal.ScreenCast";
const SESSION: &str = "org.freedesktop.portal.Session";
const REQUEST: &str = "org.freedesktop.portal.Request";
type Fields = HashMap<String, OwnedValue>;

pub fn fixture() -> bool {
    cfg!(debug_assertions) && std::env::var_os("OLO_BROWSER_SYNTHETIC_INPUTS").is_some()
}

fn destination() -> &'static str {
    if fixture() {
        // A headless test must never ask the desktop for a real picture.
        "org.olo.Browser.TestScreenCast"
    } else {
        "org.freedesktop.portal.Desktop"
    }
}

pub struct Choice {
    node: u32,
    window: bool,
    remote: OwnedFd,
}

pub struct Share {
    pub ticket: u64,
    pub window: Option<bool>,
    _cancel: Sender<()>,
}

impl Share {
    pub fn label(&self) -> &'static str {
        match self.window {
            Some(true) => tr("Sharing a window"),
            Some(false) => tr("Sharing a screen"),
            None => tr("Screen sharing"),
        }
    }
}

impl Tab {
    pub fn stop_display(&mut self, profile: &Profile) {
        if let Some(share) = self.capture.display.take() {
            let _ = self.post(profile, share.ticket, Action::StopDisplay);
            self.capture.publish(self.id, &self.state);
        }
    }
}

impl Browser {
    pub fn may_share(&self, origin: &str) -> bool {
        !self.profile.private
            && !self.profile.agent
            && !capture::locked()
            && !preferences::blocked("display-capture")
            && !origin.is_empty()
            && origin == self.tab().origin()
            && self.tab().capture.display.is_none()
    }

    pub fn choose_display(&mut self, ticket: u64, cx: &mut Cx<Self>) {
        let request = Picker { id: self.tab().id, generation: self.tab().generation, ticket, target: cx.messenger() };
        let (stop, cancel) = async_channel::bounded(1);
        if std::thread::Builder::new().name("Browser screen".into()).spawn(move || request.run(cancel)).is_err() {
            let _ = self.tab().post(&self.profile, ticket, Action::StopDisplay);
            return;
        }
        self.tab_mut().capture.display = Some(Share { ticket, window: None, _cancel: stop });
        self.reschedule(cx);
    }

    pub fn display_choice(&mut self, id: Identity, generation: u64, ticket: u64, choice: Option<Choice>, cx: &mut Cx<Self>) {
        let selected = self.tab().id == id && self.showing_page();
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id.tab == id.tab && tab.id.profile == id.profile && tab.id.generation == id.generation && tab.generation == generation) else { return };
        let Some(share) = tab.capture.display.as_mut().filter(|s| s.ticket == ticket) else { return };
        // The portal owns focus while it returns the user's choice.
        if let Some(Choice { node, window, remote }) = choice
            && selected
            && share.window.is_none()
            && !capture::locked()
            && !preferences::blocked("display-capture")
        {
            share.window = Some(window);
            if tab.post(&self.profile, ticket, Action::ChooseDisplay { node, window, remote }).is_ok() {
                tab.capture.publish(id, &tab.state);
                cx.invalidate();
                return;
            }
        }
        tab.stop_display(&self.profile);
        self.reschedule(cx);
        cx.invalidate();
    }
}

struct Picker {
    id: Identity,
    generation: u64,
    ticket: u64,
    target: Messenger<Msg>,
}

impl Picker {
    fn run(self, cancel: Receiver<()>) {
        async_io::block_on(future::or(
            async {
                let _ = cancel.recv().await;
            },
            async {
                let _ = self.session().await;
                // The tab may have moved to a different window during the call.
                crate::app(crate::AppEvent::DisplayEnded(self.id, self.generation, self.ticket));
            },
        ));
    }

    async fn session(&self) -> Option<()> {
        let bus = Connection::session().await.ok()?;
        let sender = bus.unique_name()?.trim_start_matches(':').replace('.', "_");
        let portal = Proxy::new(&bus, destination(), PATH, SCREENCAST).await.ok()?;
        let session = OwnedObjectPath::try_from(format!("{PATH}/session/{sender}/share")).ok()?;
        let control = Proxy::new(&bus, destination(), session.as_str(), SESSION).await.ok()?;
        let mut closed = control.receive_signal("Closed").await.ok()?;
        future::or(
            async {
                closed.next().await;
            },
            async {
                let choice = future::or(self.pick(&bus, &sender, &portal, &session), async {
                    Timer::after(Duration::from_secs(120)).await;
                    None
                })
                .await;
                if let Some(choice) = choice {
                    self.target.send(Msg::Display(self.id, self.generation, self.ticket, choice));
                    std::future::pending::<()>().await;
                }
            },
        )
        .await;
        let _ = control.call_noreply("Close", &()).await;
        Some(())
    }

    async fn pick(&self, bus: &Connection, sender: &str, portal: &Proxy<'_>, session: &OwnedObjectPath) -> Option<Choice> {
        let create = HashMap::from([("handle_token", Value::from("new")), ("session_handle_token", Value::from("share"))]);
        let result = request(bus, sender, portal, "CreateSession", "new", &(create,)).await?;
        let handle = <&str>::try_from(result.get("session_handle")?).ok()?;
        if handle != session.as_str() {
            return None;
        }
        let select = HashMap::from([
            ("handle_token", Value::from("select")),
            ("types", Value::from(3u32)),
            ("multiple", Value::from(false)),
            ("cursor_mode", Value::from(2u32)),
            ("persist_mode", Value::from(0u32)),
        ]);
        request(bus, sender, portal, "SelectSources", "select", &(session, select)).await?;
        let start = HashMap::from([("handle_token", Value::from("start"))]);
        let mut result = request(bus, sender, portal, "Start", "start", &(session, "", start)).await?;
        let streams: Vec<(u32, Fields)> = result.remove("streams")?.try_into().ok()?;
        let [(node, props)] = streams.as_slice() else { return None };
        let window = match u32::try_from(props.get("source_type")?).ok()? {
            1 => false,
            2 => true,
            _ => return None,
        };
        if matches!(*node, 0 | u32::MAX) {
            return None;
        }
        let fd: zbus::zvariant::OwnedFd = portal.call("OpenPipeWireRemote", &(session, Fields::new())).await.ok()?;
        Some(Choice { node: *node, window, remote: fd.into() })
    }
}

async fn request<B: serde::Serialize + zbus::zvariant::DynamicType>(bus: &Connection, sender: &str, portal: &Proxy<'_>, method: &str, token: &str, body: &B) -> Option<Fields> {
    let path = format!("{PATH}/request/{sender}/{token}");
    let request = Proxy::new(bus, destination(), path.as_str(), REQUEST).await.ok()?;
    let mut responses = request.receive_signal("Response").await.ok()?;
    let handle: OwnedObjectPath = portal.call(method, body).await.ok()?;
    if handle.as_str() != path {
        return None;
    }
    let (status, fields): (u32, Fields) = responses.next().await?.body().deserialize().ok()?;
    (status == 0).then_some(fields)
}
