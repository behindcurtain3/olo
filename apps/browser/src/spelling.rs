//! Ladybird supplies UTF-16 paragraphs. Olo checks words on a worker and
//! returns offsets in the document's units, even after a surrogate pair.

use crate::profile::Profile;
use olo_browser_engine::{Action, SpellingError};
use olo_kit_base::spell;
use std::sync::{Weak, mpsc};

pub enum Query {
    Check { ticket: u64, text: String },
    Guesses { ticket: u64, word: String },
}

impl Query {
    fn answer(self, checker: Option<&spell::Checker>) -> Action {
        match self {
            Self::Check { ticket, text } => {
                let mut errors = Vec::new();
                if let Some(checker) = checker.filter(|_| text.len() <= 32 * 1024) {
                    let mut last = 0;
                    let mut offset = 0;
                    for range in spell::words(&text) {
                        let word = &text[range.clone()];
                        if word.len() > 256 || checker.check(word) {
                            continue;
                        }
                        offset += text[last..range.start].encode_utf16().count() as u32;
                        let length = word.encode_utf16().count() as u32;
                        errors.push(SpellingError { offset, length });
                        last = range.end;
                        offset += length;
                        if errors.len() == 1024 {
                            break;
                        }
                    }
                }
                Action::Checked { ticket, errors }
            }
            Self::Guesses { ticket, word } => {
                let guesses = checker.filter(|_| word.len() <= 128).map(|c| c.suggest(&word)).unwrap_or_default();
                Action::Guessed { ticket, guesses }
            }
        }
    }
}

#[derive(Default)]
pub struct Spelling {
    queue: Option<mpsc::SyncSender<Query>>,
}

impl Spelling {
    pub fn submit(&mut self, owner: Weak<Profile>, generation: u64, request: Query) -> bool {
        let Some(profile) = owner.upgrade() else { return false };
        if self.queue.is_none() && !profile.private && !profile.agent {
            let (send, receive) = mpsc::sync_channel::<Query>(16);
            let worker = std::thread::Builder::new().name("Browser spelling".into()).spawn(move || {
                let checker = spell::load();
                for query in receive {
                    let reply = query.answer(checker.as_ref());
                    let Some(profile) = owner.upgrade() else { break };
                    profile.reply(generation, reply);
                }
            });
            if worker.is_ok() {
                self.queue = Some(send);
            }
        }
        // Even when a page fills the queue, resolve its pending callback.
        let request = match &self.queue {
            Some(queue) => match queue.try_send(request) {
                Ok(()) => return true,
                Err(mpsc::TrySendError::Disconnected(request) | mpsc::TrySendError::Full(request)) => request,
            },
            None => request,
        };
        profile.reply(generation, request.answer(None));
        true
    }
}
