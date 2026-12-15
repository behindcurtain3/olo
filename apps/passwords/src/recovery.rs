//! The lock panel asks the questions. The worker keeps the verified
//! key until the answer arrives or the attempt is cancelled.

use super::*;
use store::{Need, Opened, PasswordKey};

#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub enum Panel {
    #[default]
    Login,
    Previous,
    Busy,
    Confirm,
    Keep,
    First,
    Damaged,
    Newer,
}

#[derive(PartialEq, Eq)]
pub enum Cleanup {
    Done,
    Pending,
    Retrying,
}

impl From<bool> for Cleanup {
    fn from(pending: bool) -> Self {
        if pending { Self::Pending } else { Self::Done }
    }
}

impl Passwords {
    pub fn open_verified(&mut self, key: PasswordKey, source: OpenSource) {
        if self.lock.locked && !on_screen() && source != OpenSource::Biometric {
            self.begin_open(Open::Verified(key, source), source);
        }
    }

    pub fn open_cached(&mut self) -> bool {
        if !self.lock.locked || !self.lock.cached || self.lock.opening {
            return false;
        }
        self.begin_open(Open::Cached, OpenSource::Biometric);
        true
    }

    pub(super) fn begin_open(&mut self, access: Open, source: OpenSource) {
        self.lock.cancel();
        self.lock.opening = true;
        self.ui.clear_lock = true;
        self.opening = Some(source);
        self.loading = true;
        self.conn = Conn::Connecting;
        self.store.open(access);
        self.changed();
    }

    pub(super) fn resume_open(&mut self, answer: Open) {
        if let Some(source) = self.opening
            && !self.loading
        {
            self.begin_open(answer, source);
        }
    }

    pub(super) fn clear_open(&mut self) {
        self.receiver.finish_delivery(false);
        self.opening = None;
        self.recovery = Panel::Login;
        self.lock.opening = false;
        self.ui.clear_lock = true;
        self.cleanup = Cleanup::Done;
        self.loading = false;
    }

    pub fn cancel_open(&mut self) {
        if self.lock.locked {
            self.lock.cancel();
            self.ui.clear_lock = true;
            self.clear_open();
            self.store.close(false);
            for request in self.waiting.drain(..) {
                request.reply(Response::Locked);
            }
            self.changed();
        }
    }

    pub(super) fn unreadable(&mut self, newer: bool) {
        self.lock.cancel();
        self.clear_open();
        self.lock.opening = true;
        self.recovery = if newer { Panel::Newer } else { Panel::Damaged };
    }

    pub(super) fn needs(&mut self, source: OpenSource, need: Need) {
        if self.opening != Some(source) {
            return;
        }
        self.loading = false;
        self.receiver.finish_delivery(false);
        if source == OpenSource::Reload {
            self.clear_open();
            self.lock.cached = false;
            self.receiver.file_lock();
            self.reload_failed = true;
            return;
        }
        let error = match need {
            Need::Previous => {
                if self.recovery == Panel::Previous {
                    self.lock.error = Some(olo_kit::words::tr("That password isn’t right.").into());
                }
                self.recovery = Panel::Previous;
                return;
            }
            Need::AlreadyOpen => {
                self.recovery = Panel::Busy;
                return;
            }
            Need::Confirm => {
                self.recovery = Panel::Confirm;
                return;
            }
            Need::Kept { first } => {
                self.recovery = if first { Panel::First } else { Panel::Keep };
                return;
            }
            Need::Password => {
                self.lock.cached = false;
                "Enter your password."
            }
            Need::Exchange => "Passwords couldn’t move the unfinished save. Both files are unchanged.",
            Need::Changed => "The vault changed. Enter your password again.",
            Need::Damaged => return self.unreadable(false),
            Need::Newer => return self.unreadable(true),
            Need::Keyring => "Unlock your login keyring and try again.",
        };
        self.clear_open();
        self.lock.error = Some(olo_kit::words::tr(error).into());
    }

    pub(super) fn opened(&mut self, opened: Opened) {
        if self.opening != Some(opened.source) {
            return;
        }
        if self.screen_locked || !self.receiver.permits(opened.source) {
            self.close_store(true);
            return;
        }
        if matches!(opened.source, OpenSource::Prompt | OpenSource::Deskbar) {
            self.receiver.explicit();
        }
        self.lock.cached = true;
        self.cleanup = opened.pending.into();
        self.now_unlocked();
        self.receiver.opened();
        if opened.source == OpenSource::Reload
            && let Some(at) = self.receiver.previous_use.take()
        {
            self.last_use = at;
        }
        self.sync_lost = opened.sync_lost;
        if let Some(kept) = opened.kept {
            self.files_kept(kept.original, kept.copy);
        }
    }

    fn files_kept(&mut self, original: PathBuf, copy: Option<PathBuf>) {
        let mut message = olo_kit::tr!("Passwords kept the original file at “{}”.", original.display());
        if let Some(copy) = copy {
            message.push_str("\n\n");
            message.push_str(&olo_kit::tr!("To open “{}”, quit Passwords, move “passwords.vault” aside and copy this file to “passwords.vault” in the same folder.", copy.display()));
        }
        self.alert("Files Kept", "passwords", message, &["OK"], |_, _| {});
    }

    pub fn retry_cleanup(&mut self) {
        if !self.lock.locked && self.cleanup == Cleanup::Pending {
            self.cleanup = Cleanup::Retrying;
            self.store.send(Job::Cleanup);
            self.changed();
        }
    }
}
