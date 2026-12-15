//! app_server's private connection to the session's Passwords and the
//! one-use connection to each locker. Only the Wayland unlock arms a
//! read from that locker. Deriving the key can finish after the desktop
//! comes back.
use std::{io, os::fd::AsFd, sync::Mutex};

use olo_protocol::passwords_link::{Link, Message, Policy, Role, SYNC};
use smithay::reexports::calloop::{Interest, Mode, PostAction, RegistrationToken, generic::Generic};

use crate::state::{AnvilState, Backend};

mod reload;

static SESSION: Mutex<Option<Link>> = Mutex::new(None);

/// Set once in main, before the backend starts its threads.
pub fn from_session(link: Link) {
    *SESSION.lock().unwrap() = Some(link);
}

// Both versions announce Ready. The first check tells us whether
// Passwords can confirm that the vault accepted the interval.
#[derive(Debug, Default, PartialEq, Eq)]
enum Handshake {
    #[default]
    Waiting,
    Ready,
    Legacy,
    Confirming,
}

#[derive(Default)]
pub(crate) struct Passwords {
    parent: Option<Link>,
    pending: Option<reload::Pending>,
    direct: Option<(Link, RegistrationToken)>,
    handshake: Handshake,
    pub(crate) applying: Option<crate::approve::Applying>,
    manual: bool,
    cycle: u64,
    locker: Option<Link>,
    proof: Option<RegistrationToken>,
    pub(crate) interval: u64,
}

impl Passwords {
    pub(crate) fn ready(&self) -> bool {
        self.handshake != Handshake::Waiting
    }

    pub(crate) fn legacy(&self) -> bool {
        self.handshake == Handshake::Legacy
    }

    pub(crate) fn binding(&self) -> Option<(u64, u64)> {
        let (link, _) = self.direct.as_ref()?;
        (self.handshake == Handshake::Confirming).then_some((link.connection(), self.cycle))
    }
}

impl std::fmt::Debug for Passwords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Passwords").field("handshake", &self.handshake).finish_non_exhaustive()
    }
}

impl<B: Backend + 'static> AnvilState<B> {
    pub(crate) fn connect_passwords(&mut self) {
        if let Some(link) = SESSION.lock().unwrap().take() {
            let Ok(fd) = link.as_fd().try_clone_to_owned() else { return };
            self.passwords.parent = Some(link);
            let registration = self.handle.insert_source(Generic::new(fd, Interest::READ, Mode::Level), |_, _, state| {
                match state.private_control() {
                    Ok(()) => (),
                    Err(_) => {
                        state.passwords.parent = None;
                        state.discard_passwords_reload("lost the session during reload");
                        state.disconnect_passwords();
                        return Ok(PostAction::Remove);
                    }
                }
                Ok(PostAction::Continue)
            });
            if registration.is_err() {
                self.passwords.parent = None;
            }
        }
    }

    pub(crate) fn attach_passwords(&mut self, link: Link) {
        self.disconnect_passwords();
        let Ok(fd) = link.as_fd().try_clone_to_owned() else { return };
        let connection = link.connection();
        let token = self.handle.insert_source(Generic::new(fd, Interest::READ, Mode::Level), move |_, _, state| {
            let Some((link, _)) = &state.passwords.direct else { return Ok(PostAction::Remove) };
            if connection != link.connection() {
                return Ok(PostAction::Remove);
            }
            match link.receive() {
                Ok(message) => state.passwords_request(message),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(_) => state.disconnect_passwords(),
            }
            Ok(PostAction::Continue)
        });
        if let Ok(token) = token {
            self.passwords.direct = Some((link, token));
        }
    }

    fn retire_direct(&mut self) -> Option<Link> {
        self.cancel_proof();
        self.passwords.handshake = Handshake::Waiting;
        let (link, token) = self.passwords.direct.take()?;
        self.handle.remove(token);
        Some(link)
    }

    fn disconnect_passwords(&mut self) {
        if self.retire_direct().is_some() {
            self.end_auto_approve("Passwords disconnected");
        }
    }

    pub(crate) fn tell_passwords(&mut self, message: Message) {
        if self.passwords.ready() && self.passwords.direct.as_ref().is_some_and(|(link, _)| link.send(message).is_err()) {
            self.disconnect_passwords();
        }
    }

    fn passwords_request(&mut self, message: Message) {
        match message {
            Message::Ready if !self.passwords.ready() => {
                self.passwords.handshake = Handshake::Ready;
                self.passwords_changed();
            }
            _ if !self.passwords.ready() => self.disconnect_passwords(),
            Message::FileLock => {
                self.passwords.manual = true;
                self.end_auto_approve("File Lock");
                self.passwords_changed();
            }
            Message::ExplicitUnlock(cycle) => {
                if cycle == self.passwords.cycle && !self.lock.locked() && self.passwords.manual {
                    self.passwords.manual = false;
                    self.passwords_changed();
                } else if cycle != self.passwords.cycle || self.lock.locked() {
                    self.tell_passwords(Message::State(self.passwords.cycle, self.passwords_policy()));
                }
            }
            Message::Check(SYNC) if self.passwords.handshake == Handshake::Ready => {
                self.passwords.handshake = Handshake::Confirming;
                self.auto_approve_tick();
                let policy = self.passwords_policy();
                let until = if policy.olo && !policy.locked && !policy.manual { self.resume_until().or_else(|| self.auto_approve_until()).unwrap_or(0) } else { 0 };
                self.tell_passwords(Message::Sync { interval: self.passwords.interval, until });
            }
            Message::Applied { interval, cycle, opened } if self.passwords.handshake == Handshake::Confirming => self.delivered(interval, cycle, opened),
            Message::Check(request) if request != SYNC => {
                if request == 0 && self.passwords.handshake == Handshake::Ready {
                    self.passwords.handshake = Handshake::Legacy;
                    // Older Passwords cannot confirm a transferred interval.
                    self.cancel_delivery(crate::approve::UPDATE);
                }
                self.auto_approve_tick();
                let policy = self.passwords_policy();
                let until = if policy.olo && !policy.locked && !policy.manual { self.auto_approve_until().unwrap_or(0) } else { 0 };
                self.tell_passwords(Message::Decision { request, interval: self.passwords.interval, until });
            }
            _ => self.disconnect_passwords(),
        }
    }

    pub(crate) fn passwords_policy(&self) -> Policy {
        let settings = &self.settings.security.passwords;
        Policy { locked: self.lock.locked(), olo: settings.manager == olo_protocol::PasswordManager::Olo, unlock_with_screen: settings.unlock_with_screen, manual: self.passwords.manual }
    }

    pub(crate) fn cancel_proof(&mut self) {
        self.passwords.locker = None;
        if let Some(token) = self.passwords.proof.take() {
            self.handle.remove(token);
        }
    }

    pub(crate) fn passwords_changed(&mut self) {
        self.cancel_passwords_reload("password settings changed during reload");
        self.cancel_proof();
        self.passwords.cycle += 1;
        self.tell_passwords(Message::State(self.passwords.cycle, self.passwords_policy()));
    }

    pub(crate) fn locker_started(&mut self, link: Link) {
        self.cancel_proof();
        let policy = self.passwords_policy();
        if self.passwords.ready() && policy.locked && policy.olo && policy.unlock_with_screen && !policy.manual && link.send(Message::State(self.passwords.cycle, policy)).is_ok() {
            self.passwords.locker = Some(link);
        }
    }

    /// Called only for the current locker's Wayland unlock. The locker
    /// can send one result. A new lock or policy drops the source.
    pub(crate) fn screen_opened(&mut self) {
        let cycle = self.passwords.cycle;
        self.tell_passwords(Message::State(cycle, self.passwords_policy()));
        let Some(locker) = self.passwords.locker.take() else { return };
        self.passwords.proof = self
            .handle
            .insert_source(Generic::new(locker, Interest::READ, Mode::Level), move |_, link, state| {
                if state.passwords.cycle != cycle {
                    return Ok(PostAction::Remove);
                }
                let result = link.receive();
                if matches!(&result, Err(e) if e.kind() == io::ErrorKind::WouldBlock) {
                    return Ok(PostAction::Continue);
                }
                state.passwords.proof = None;
                if let Ok(Message::Screen(id, method)) = result
                    && id == cycle
                    && !state.lock.locked()
                {
                    state.tell_passwords(Message::Screen(id, method));
                }
                Ok(PostAction::Remove)
            })
            .ok();
    }
}

#[cfg(all(test, feature = "udev"))]
pub(crate) fn next(rig: &mut crate::test_panels::Rig, peer: &Link) -> Message {
    loop {
        match peer.receive() {
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => rig.step(),
            message => return message.unwrap(),
        }
    }
}
