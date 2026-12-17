//! Hub checks the document's grant and supplies its origin. Page text goes
//! in the title and body. A click returns to the Hub that posted the notification.

use super::{capture, preferences, profile::Profile, session};
use olo_browser_engine::{Action, NoticeAnswer};
use olo_kit::{
    notify::{Note, NoteEvent, NoteId, Notifier},
    words::tr,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak, mpsc},
    time::Duration,
};

pub enum Request {
    Show { id: u64, replaces: Option<u64>, origin: String, title: String, body: String, sticky: bool },
    Close(u64),
}

fn answer(owner: &Weak<Profile>, generation: u64, id: u64, answer: NoticeAnswer) {
    if let Some(profile) = owner.upgrade() {
        profile.reply(generation, Action::Notice { notification: id, answer });
    }
}

#[derive(Default)]
pub struct Notices(Option<mpsc::SyncSender<Request>>);

impl Notices {
    pub fn submit(&mut self, profile: &Arc<Profile>, generation: u64, request: Request) {
        let id = match &request {
            Request::Show { id, .. } | Request::Close(id) => *id,
        };
        let closing = matches!(request, Request::Close(_));
        if !profile.private && !profile.agent && (closing || !preferences::blocked("notifications")) {
            if self.0.is_none() && !closing {
                let (tx, rx) = mpsc::sync_channel(32);
                let owner = Arc::downgrade(profile);
                if std::thread::Builder::new().name("Browser notices".into()).spawn(move || serve(owner, generation, rx)).is_ok() {
                    self.0 = Some(tx);
                }
            }
            if self.0.as_ref().is_some_and(|tx| tx.try_send(request).is_ok()) {
                return;
            }
        }
        profile.reply(generation, Action::Notice { notification: id, answer: if closing { NoticeAnswer::Closed } else { NoticeAnswer::Failed } });
    }
}

fn serve(owner: Weak<Profile>, generation: u64, rx: mpsc::Receiver<Request>) {
    let live = Arc::new(Mutex::new(HashMap::<NoteId, u64>::new()));
    let targets = live.clone();
    let source = owner.clone();
    let notes = Notifier::with_events("Browser", "olo-browser", move |event| {
        let (id, response) = match event {
            NoteEvent::Action { id, .. } if !capture::locked() && !preferences::blocked("notifications") => (id, NoticeAnswer::Clicked),
            NoteEvent::Closed { id } => (id, NoticeAnswer::Closed),
            _ => return,
        };
        let mut targets = targets.lock().unwrap();
        let target = if matches!(response, NoticeAnswer::Closed) { targets.remove(&id) } else { targets.get(&id).copied() };
        drop(targets);
        if let Some(ticket) = target {
            answer(&source, generation, ticket, response);
        }
    });
    while let Ok(request) = rx.recv() {
        let mut entries = live.lock().unwrap();
        let (id, key) = match request {
            Request::Show { id, replaces, origin, title, body, sticky } => {
                let old = entries.iter().find_map(|(key, &ticket)| (Some(ticket) == replaces).then_some(*key));
                if preferences::blocked("notifications") || origin.is_empty() || (old.is_none() && entries.len() >= 64) {
                    if let Some(old) = old {
                        entries.remove(&old);
                        notes.close(old);
                    }
                    drop(entries);
                    answer(&owner, generation, id, NoticeAnswer::Failed);
                    continue;
                }
                let title = olo_kit::notify::escape(&session::clean_title(&title));
                let mut note = Note::new(title).body(session::clean_title(&body)).action("default", tr("Show")).sticky(sticky);
                note.look.source = Some(origin);
                let key = notes.show(old, note);
                entries.insert(key, id);
                (id, key)
            }
            Request::Close(id) => {
                if let Some(key) = entries.iter().find_map(|(key, &ticket)| (ticket == id).then_some(*key)) {
                    entries.remove(&key);
                    notes.close(key);
                }
                drop(entries);
                answer(&owner, generation, id, NoticeAnswer::Closed);
                continue;
            }
        };
        drop(entries);
        if notes.sync(Duration::from_secs(2)) {
            answer(&owner, generation, id, NoticeAnswer::Shown);
        } else {
            live.lock().unwrap().remove(&key);
            notes.close(key);
            answer(&owner, generation, id, NoticeAnswer::Failed);
        }
    }
    for key in live.lock().unwrap().keys() {
        notes.close(*key);
    }
}
