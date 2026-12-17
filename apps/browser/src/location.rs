//! Hub checks the site's grant. Browser then asks the desktop for a city
//! location. Each request owns a portal session and a separate bus connection.
//! Closing a tab drops its cancellation sender, even while Start is pending.

use crate::{capture, preferences, profile::Profile};
use async_channel::{Receiver, Sender};
use async_io::Timer;
use futures_lite::{StreamExt, future};
use olo_browser_engine::Action;
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
    time::Duration,
};
use zbus::{
    Connection, Proxy,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

fn destination() -> &'static str {
    if crate::share::fixture() { "org.olo.Browser.TestLocation" } else { "org.freedesktop.portal.Desktop" }
}
const PATH: &str = "/org/freedesktop/portal/desktop";
const LOCATION: &str = "org.freedesktop.portal.Location";
const SESSION: &str = "org.freedesktop.portal.Session";
const REQUEST: &str = "org.freedesktop.portal.Request";
type Fields = HashMap<String, OwnedValue>;

#[derive(Default)]
pub struct Locations(HashMap<u64, Sender<()>>);

struct Request {
    owner: Weak<Profile>,
    generation: u64,
    ticket: u64,
    watch: bool,
}

enum Failure {
    Denied,
    Unavailable,
}

impl From<zbus::Error> for Failure {
    fn from(_: zbus::Error) -> Self {
        Self::Unavailable
    }
}

fn blocked() -> bool {
    capture::locked() || preferences::blocked("geolocation")
}

impl Locations {
    pub fn cancel(&mut self, ticket: u64) {
        self.0.remove(&ticket);
    }

    pub fn start(&mut self, owner: &Arc<Profile>, generation: u64, ticket: u64, watch: bool) {
        self.0.retain(|_, sender| !sender.is_closed());
        let denied = owner.agent || blocked();
        if !denied && self.0.len() < 8 && !self.0.contains_key(&ticket) {
            let (stop, cancel) = async_channel::bounded(1);
            let request = Request { owner: Arc::downgrade(owner), generation, ticket, watch };
            if std::thread::Builder::new().name("Browser location".into()).spawn(move || request.run(cancel)).is_ok() {
                self.0.insert(ticket, stop);
                return;
            }
        }
        owner.reply(generation, Action::Location { ticket, position: None, denied });
    }
}

impl Request {
    fn run(self, cancel: Receiver<()>) {
        let result = async_io::block_on(future::or(
            async {
                let _ = cancel.recv().await;
                Ok(())
            },
            self.locate(),
        ));
        if let Err(failure) = result
            && !cancel.is_closed()
            && let Some(profile) = self.owner.upgrade()
        {
            profile.reply(self.generation, Action::Location { ticket: self.ticket, position: None, denied: matches!(failure, Failure::Denied) });
        }
    }

    async fn locate(&self) -> Result<(), Failure> {
        if blocked() {
            return Err(Failure::Denied);
        }
        let bus = Connection::session().await?;
        let portal = Proxy::new(&bus, destination(), PATH, LOCATION).await?;
        let sender = bus.unique_name().ok_or(Failure::Unavailable)?.trim_start_matches(':').replace('.', "_");
        let handle = format!("{PATH}/request/{sender}/start");
        let request = Proxy::new(&bus, destination(), handle.as_str(), REQUEST).await?;
        let options = HashMap::from([("session_handle_token", Value::from("position")), ("accuracy", Value::from(2_u32)), ("time-threshold", Value::from(1_u32))]);
        let path: OwnedObjectPath = portal.call("CreateSession", &(options,)).await?;
        if path.as_str() != format!("{PATH}/session/{sender}/position") {
            return Err(Failure::Unavailable);
        }
        let session = Proxy::new(&bus, destination(), path.as_str(), SESSION).await?;
        let mut closed = session.receive_signal("Closed").await?;
        let result = future::or(
            async {
                closed.next().await;
                Err(Failure::Denied)
            },
            self.positions(&portal, &request, &path),
        )
        .await;
        let _ = session.call_noreply("Close", &()).await;
        result
    }

    async fn positions(&self, portal: &Proxy<'_>, request: &Proxy<'_>, path: &OwnedObjectPath) -> Result<(), Failure> {
        // A portal can send either signal before it replies to Start.
        let mut responses = request.receive_signal("Response").await?;
        let mut updates = portal.receive_signal("LocationUpdated").await?;
        let first = async {
            let options = HashMap::from([("handle_token", Value::from("start"))]);
            let handle: OwnedObjectPath = portal.call("Start", &(path, "", options)).await?;
            if handle.as_str() != request.path().as_str() {
                return Err(Failure::Unavailable);
            }
            let reply = responses.next().await.ok_or(Failure::Unavailable)?;
            let (status, _): (u32, Fields) = reply.body().deserialize()?;
            if status != 0 {
                return Err(Failure::Denied);
            }
            self.next(&mut updates, path).await
        };
        future::or(first, async {
            Timer::after(Duration::from_secs(60)).await;
            Err(Failure::Unavailable)
        })
        .await?;
        if self.watch {
            loop {
                self.next(&mut updates, path).await?;
            }
        }
        Ok(())
    }

    async fn next(&self, signals: &mut zbus::proxy::SignalStream<'_>, path: &OwnedObjectPath) -> Result<(), Failure> {
        loop {
            let update = signals.next().await.ok_or(Failure::Unavailable)?;
            let (session, fields): (OwnedObjectPath, Fields) = update.body().deserialize()?;
            if session != *path {
                continue;
            }
            let field = |name: &str| fields.get(name).and_then(|v| f64::try_from(v).ok()).filter(|x| x.is_finite()).ok_or(Failure::Unavailable);
            let position = [field("Latitude")?, field("Longitude")?, field("Accuracy")?];
            if position[0].abs() > 90.0 || position[1].abs() > 180.0 || position[2] < 0.0 {
                return Err(Failure::Unavailable);
            }
            let profile = self.owner.upgrade().ok_or(Failure::Denied)?;
            if blocked() {
                return Err(Failure::Denied);
            }
            profile.reply(self.generation, Action::Location { ticket: self.ticket, position: Some(position), denied: false });
            return Ok(());
        }
    }
}
