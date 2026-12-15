//! The desktop portal owns each impl.Session it creates. Its Close can
//! cross our Closed signal. It also calls Close after a failed CreateMonitor.
//! Keep the reply address briefly in both cases, never the grant.

use crate::portal::ToUi;
use olo_sync::Mutex;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::Duration,
};
use zbus::{Connection, fdo, message::Header, object_server::SignalEmitter, zvariant::OwnedObjectPath};

// Allow one D-Bus call timeout for a crossing Close. Older frontends
// need not answer Closed at all. Bound their outstanding replies too.
const GRACE: Duration = Duration::from_secs(25);
pub(crate) const MAX_REPLIES: usize = 64;

type Release = Box<dyn FnOnce() + Send + Sync>;

/// A pending question and a stream loss belong to one use of a path.
#[derive(Clone, Default)]
pub(crate) struct Lifetime(Arc<Mutex<Questions>>);

#[derive(Default)]
struct Questions {
    closed: bool,
    waiting: HashMap<String, Release>,
}

impl Lifetime {
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn closed(&self) -> bool {
        self.0.lock().unwrap().closed
    }

    pub async fn ask<T: Send + 'static>(
        &self,
        server: &zbus::ObjectServer,
        handle: &OwnedObjectPath,
        ui: &Arc<dyn Fn(ToUi) + Send + Sync>,
        question: impl FnOnce(async_channel::Sender<T>) -> ToUi,
    ) -> Option<T> {
        let request = crate::portal::RequestObject { handle: handle.to_string(), to_ui: ui.clone() };
        match server.at(handle.as_ref(), request).await {
            Ok(true) => {}
            Ok(false) => return None,
            Err(e) => {
                tracing::warn!("portal: couldn't export the question: {e}");
                return None;
            }
        }
        let (tx, rx) = async_channel::bounded(1);
        let message = question(tx);
        {
            let mut questions = self.0.lock().unwrap();
            if !questions.closed {
                let (cancel, dismiss, id) = (rx.clone(), ui.clone(), handle.to_string());
                questions.waiting.insert(
                    id.clone(),
                    Box::new(move || {
                        dismiss(ToUi::Cancel(id));
                        cancel.close();
                    }),
                );
                ui(message);
            } else {
                rx.close();
            }
        }
        let result = rx.recv().await.ok();
        self.0.lock().unwrap().waiting.remove(handle.as_str());
        if let Err(e) = server.remove::<crate::portal::RequestObject, _>(handle.as_ref()).await {
            tracing::warn!("portal: couldn't remove the question: {e}");
        }
        result.filter(|_| !self.closed())
    }

    fn cancel(&self) {
        let mut questions = self.0.lock().unwrap();
        questions.closed = true;
        let waiting = std::mem::take(&mut questions.waiting);
        drop(questions);
        for cancel in waiting.into_values() {
            cancel();
        }
    }
}

#[derive(Default, Clone)]
pub(crate) struct Registry(Arc<Mutex<Objects>>);

#[derive(Default)]
struct Objects {
    paths: HashMap<OwnedObjectPath, Arc<Entry>>,
    replies: VecDeque<Arc<Entry>>,
}

struct Entry {
    path: OwnedObjectPath,
    owner: zbus::names::OwnedUniqueName,
    lifetime: Lifetime,
    // Serialize export, notification and removal for this path only.
    state: async_lock::Mutex<State>,
}

enum State {
    Open(Release),
    Reply { _timer: zbus::Task<()> },
    Gone,
}

struct SessionObject {
    entry: Arc<Entry>,
    registry: Registry,
}

impl Registry {
    async fn connected(conn: &Connection, owner: &zbus::names::UniqueName<'_>) -> fdo::Result<bool> {
        fdo::DBusProxy::new(conn).await?.name_has_owner(owner.clone().into()).await
    }

    /// Reserve before exporting. A Close already in flight can see
    /// the object as soon as at() succeeds.
    pub async fn create(&self, conn: &Connection, header: Header<'_>, path: &OwnedObjectPath, install: impl FnOnce(Lifetime) -> Option<Release>) -> bool {
        let Some(owner) = header.sender() else { return false };
        // After Closed, the same frontend can reuse the path without
        // sending Close. A different connection must wait until the bus
        // confirms the previous owner is gone. Its loss signal may lag.
        let previous = self.0.lock().unwrap().paths.get(path).cloned();
        if let Some(old) = previous {
            if old.owner.as_str() == owner.as_str() {
                if matches!(*old.state.lock().await, State::Open(_)) {
                    return false;
                }
            } else {
                match Self::connected(conn, &old.owner).await {
                    Ok(false) => {}
                    Ok(true) => return false,
                    Err(e) => {
                        tracing::warn!("portal: couldn't check the previous session owner: {e}");
                        return false;
                    }
                }
            }
            self.retire(conn, &old).await;
        }
        let entry = Arc::new(Entry { path: path.clone(), owner: owner.clone().into(), lifetime: Lifetime::default(), state: async_lock::Mutex::new(State::Gone) });
        let mut state = entry.state.lock().await;
        {
            let mut objects = self.0.lock().unwrap();
            if objects.paths.contains_key(path) {
                return false;
            }
            objects.paths.insert(path.clone(), entry.clone());
        }
        let object = SessionObject { entry: entry.clone(), registry: self.clone() };
        match conn.object_server().at(path.as_ref(), object).await {
            Ok(true) => {}
            result => {
                self.0.lock().unwrap().paths.remove(path);
                tracing::warn!("portal: couldn't export session {path}: {result:?}");
                return false;
            }
        }
        let oldest = match install(entry.lifetime.clone()) {
            Some(release) => {
                *state = State::Open(release);
                None
            }
            None => self.keep_reply(conn, &entry, &mut state),
        };
        drop(state);
        if let Some(old) = oldest {
            self.retire(conn, &old).await;
        }
        // NameOwnerChanged might have arrived before the reservation.
        match Self::connected(conn, owner).await {
            Ok(true) => !entry.lifetime.closed(),
            result => {
                if let Err(e) = result {
                    tracing::warn!("portal: couldn't verify session owner: {e}");
                }
                self.retire(conn, &entry).await;
                false
            }
        }
    }

    fn keep_reply(&self, conn: &Connection, entry: &Arc<Entry>, state: &mut State) -> Option<Arc<Entry>> {
        let (registry, bus, expired) = (self.clone(), conn.clone(), entry.clone());
        *state = State::Reply {
            _timer: conn.executor().spawn(
                async move {
                    async_io::Timer::after(GRACE).await;
                    // Removal drops the timer. Run it on a separate task.
                    registry.schedule(&bus, expired);
                },
                "portal-session-reply",
            ),
        };
        let mut objects = self.0.lock().unwrap();
        objects.replies.push_back(entry.clone());
        if objects.replies.len() > MAX_REPLIES { objects.replies.pop_front() } else { None }
    }

    pub async fn stop(&self, conn: &Connection, path: &OwnedObjectPath, lifetime: &Lifetime) {
        let Some(entry) = self.0.lock().unwrap().paths.get(path).cloned() else { return };
        if !entry.lifetime.same(lifetime) {
            return;
        }
        let mut state = entry.state.lock().await;
        if !matches!(*state, State::Open(_)) {
            return;
        }
        Self::release(&entry, &mut state);
        let notify = async {
            let emitter = SignalEmitter::new(conn, path.as_ref())?;
            SessionObject::closed(&emitter).await
        }
        .await;
        if let Err(e) = notify {
            tracing::warn!("portal: couldn't tell the desktop portal that {path} closed: {e}");
        }
        let oldest = self.keep_reply(conn, &entry, &mut state);
        drop(state);
        if let Some(old) = oldest {
            self.retire(conn, &old).await;
        }
    }

    fn release(entry: &Entry, state: &mut State) {
        if let State::Open(release) = std::mem::replace(state, State::Gone) {
            entry.lifetime.cancel();
            release();
        }
    }

    async fn remove(&self, conn: &Connection, entry: &Entry) -> zbus::Result<()> {
        let mut state = entry.state.lock().await;
        if matches!(*state, State::Gone) {
            return Ok(());
        }
        Self::release(entry, &mut state);
        let removed = conn.object_server().remove::<SessionObject, _>(entry.path.as_ref()).await;
        let mut objects = self.0.lock().unwrap();
        objects.paths.remove(&entry.path);
        objects.replies.retain(|old| !std::ptr::eq(old.as_ref(), entry));
        removed.map(|_| ())
    }

    async fn retire(&self, conn: &Connection, entry: &Entry) {
        if let Err(e) = self.remove(conn, entry).await {
            tracing::warn!("portal: couldn't remove session {}: {e}", entry.path);
        }
    }

    fn schedule(&self, conn: &Connection, entry: Arc<Entry>) {
        let (registry, bus) = (self.clone(), conn.clone());
        conn.executor().spawn(async move { registry.retire(&bus, &entry).await }, "portal-session-remove").detach();
    }

    pub fn left(&self, conn: &Connection, owner: &str) {
        let entries: Vec<_> = self.0.lock().unwrap().paths.values().filter(|entry| entry.owner.as_str() == owner).cloned().collect();
        for entry in entries {
            self.schedule(conn, entry);
        }
    }
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Session")]
impl SessionObject {
    async fn close(&self, #[zbus(connection)] conn: &Connection, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        if header.sender().is_none_or(|owner| owner.as_str() != self.entry.owner.as_str()) {
            return Err(fdo::Error::AccessDenied("Another connection owns this session.".into()));
        }
        self.registry.remove(conn, &self.entry).await?;
        Ok(())
    }

    #[zbus(signal)]
    async fn closed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        1
    }
}
