//! Suspend decisions before either program goes away. Only the
//! session's Commit can make the remaining interval available again.
use super::*;
use crate::approve::AutoApprove;
use olo_protocol::passwords_link::reload::{Control, Exchange, Phase};
use std::{
    os::fd::OwnedFd,
    time::{Duration, SystemTime},
};
use zeroize::Zeroizing;

// Older sessions look for the v1 reader in the installed program.
const V1: &[u8] = b"olo-app-server/passwords-reload/1";
const V2: &[u8] = b"olo-app-server/passwords-reload/2";

struct Saved {
    awake: bool,
    manual: bool,
    olo: bool,
    approval: Option<(u64, SystemTime, Zeroizing<String>)>,
}

pub(super) struct Pending {
    exchange: Exchange,
    phase: Phase,
    saved: Option<Saved>,
    pair: Option<Link>,
    // Stop reading before Prepared. Keep the socket alive until both
    // children have suspended their direct readers.
    old: Option<Link>,
    // The outgoing server hands the secret to Session but remains
    // responsible for ending the interval if the transfer fails.
    interval: Option<u64>,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl Saved {
    fn record(&self, exchange: Exchange) -> io::Result<OwnedFd> {
        let len = self.approval.as_ref().map_or(0, |(_, _, text)| text.len() + 20);
        let mut body = Zeroizing::new(Vec::with_capacity(V2.len() + 3 + len));
        body.extend_from_slice(V2);
        body.extend_from_slice(&[self.awake as u8, self.manual as u8, self.olo as u8]);
        if let Some((interval, until, secret)) = &self.approval {
            let at = until.duration_since(SystemTime::UNIX_EPOCH).map_err(|_| invalid())?;
            body.extend_from_slice(&interval.to_le_bytes());
            body.extend_from_slice(&at.as_secs().to_le_bytes());
            body.extend_from_slice(&at.subsec_nanos().to_le_bytes());
            body.extend_from_slice(secret.as_bytes());
        }
        exchange.record(Role::Server, &body, None)
    }

    fn read(exchange: Exchange, fd: OwnedFd) -> io::Result<Self> {
        let (body, _) = exchange.open(Role::Server, fd)?;
        let (awake, fields) = if let Some(&[awake @ 0..=1, ref fields @ ..]) = body.strip_prefix(V2) {
            (awake != 0, fields)
        } else {
            // A v1 record cannot rule out an open Passwords window.
            // Require confirmation even when the SSH agent is off.
            (true, body.strip_prefix(std::hint::black_box(V1)).ok_or_else(invalid)?)
        };
        let &[manual @ 0..=1, olo @ 0..=1, ref bytes @ ..] = fields else { return Err(invalid()) };
        let approval = if bytes.is_empty() {
            None
        } else {
            if bytes.len() < 20 || manual != 0 {
                return Err(invalid());
            }
            let interval = u64::from_le_bytes(bytes[..8].try_into().unwrap());
            let secs = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
            let nanos = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
            if nanos >= 1_000_000_000 || interval == 0 {
                return Err(invalid());
            }
            let until = SystemTime::UNIX_EPOCH.checked_add(Duration::new(secs, nanos)).ok_or_else(invalid)?;
            let secret = std::str::from_utf8(&bytes[20..]).map_err(|_| invalid())?;
            Some((interval, until, Zeroizing::new(secret.to_owned())))
        };
        Ok(Self { awake, manual: manual != 0, olo: olo != 0, approval })
    }
}

impl<B: Backend + 'static> AnvilState<B> {
    fn parent(&self) -> io::Result<&Link> {
        self.passwords.parent.as_ref().ok_or_else(invalid)
    }

    pub(crate) fn passwords_suspended(&self) -> bool {
        self.passwords.pending.is_some()
    }

    pub(crate) fn cancel_passwords_reload(&mut self, why: &str) {
        if let Some(pending) = &self.passwords.pending
            && let Ok(parent) = self.parent()
        {
            let _ = parent.change(Role::Server, pending.exchange, Phase::Abort, None);
        }
        self.discard_passwords_reload(why);
    }

    pub(super) fn discard_passwords_reload(&mut self, why: &str) {
        let Some(pending) = self.passwords.pending.take() else { return };
        if let Some(interval) = pending.interval {
            if let Some(old) = pending.old {
                let _ = old.send(Message::End(interval));
            } else {
                self.tell_passwords(Message::End(interval));
            }
            tracing::info!(why, "approving without asking: ended");
            self.power_changed();
        }
    }

    fn prepare_passwords(&mut self, x: Exchange) -> io::Result<()> {
        if self.passwords.pending.is_some() || x.server != std::process::id() as i32 || self.passwords.direct.as_ref().is_none_or(|(link, _)| link.connection() != x.old) {
            return Err(invalid());
        }
        self.cancel_check();
        let policy = self.passwords_policy();
        if policy.manual || policy.locked {
            self.end_auto_approve("locked before reload");
        }
        self.auto_approve_tick();
        let ready = self.passwords.ready();
        let old = self.retire_direct().filter(|_| ready);
        let approval = self.auto_approve.take().map(|a| (self.passwords.interval, a.until, a.suspend()));
        let saved = Saved { awake: ready, manual: policy.manual, olo: policy.olo, approval };
        let interval = saved.approval.as_ref().map(|a| a.0);
        self.passwords.pending = Some(Pending { exchange: x, phase: Phase::Prepared, saved: None, pair: None, old, interval });
        let record = if x.replacing == Role::Server {
            Some(saved.record(x)?)
        } else {
            self.passwords.pending.as_mut().unwrap().saved = Some(saved);
            None
        };
        self.parent()?.change(Role::Server, x, Phase::Prepared, record.as_ref().map(AsFd::as_fd))
    }

    fn replace_passwords(&mut self, x: Exchange, record: Option<OwnedFd>) -> io::Result<()> {
        if let Some(fd) = record {
            if self.passwords.pending.is_some() || self.passwords.direct.is_some() {
                return Err(invalid());
            }
            let saved = Saved::read(x, fd)?;
            self.passwords.manual = saved.manual;
            let interval = saved.approval.as_ref().map(|a| a.0);
            self.passwords.pending = Some(Pending { exchange: x, phase: Phase::Replace, saved: Some(saved), pair: None, old: None, interval });
        } else {
            let pending = self.passwords.pending.as_mut().filter(|p| p.exchange == x && p.phase == Phase::Prepared && p.saved.is_some()).ok_or_else(invalid)?;
            pending.phase = Phase::Replace;
            pending.old = None;
        }
        Ok(())
    }

    fn commit_passwords(&mut self, x: Exchange) -> io::Result<()> {
        let pending = self.passwords.pending.as_mut().filter(|p| p.exchange == x && p.phase == Phase::Joined).ok_or_else(invalid)?;
        let pair = pending.pair.take().ok_or_else(invalid)?;
        let saved = pending.saved.take().ok_or_else(invalid)?;
        self.attach_passwords(pair);
        if self.passwords.direct.is_none() {
            return Err(invalid());
        }
        let policy = self.passwords_policy();
        if let Some((interval, until, secret)) = saved.approval
            && !policy.locked
            && !policy.manual
            && saved.olo == policy.olo
            && SystemTime::now() < until
        {
            self.passwords.pending = None;
            self.passwords.interval = interval;
            let approval = AutoApprove::resume(until, secret);
            // The replacement socket still awaits Ready. Only the outgoing
            // server knows whether Passwords was open before the reload.
            if self.needs_passwords(saved.awake) {
                self.await_delivery(approval, None);
            } else {
                self.auto_approve = Some(approval);
                self.power_changed();
            }
        } else {
            self.discard_passwords_reload("approval expired or policy changed during reload");
        }
        Ok(())
    }

    pub(super) fn private_control(&mut self) -> io::Result<()> {
        let packet = match self.parent()?.control(Role::Server) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            result => result?,
        };
        match packet {
            Control::Pair(link) => {
                if let Some(p) = &mut self.passwords.pending {
                    if p.phase != Phase::Replace || link.connection() != p.exchange.new {
                        return Err(invalid());
                    }
                    p.phase = Phase::Joined;
                    p.pair = Some(link);
                    let x = p.exchange;
                    self.parent()?.change(Role::Server, x, Phase::Joined, None)
                } else {
                    // Only Commit can carry an interval. An older server
                    // could have started one while the agent was absent.
                    if self.passwords_policy().olo && self.passwords.direct.is_none() {
                        self.end_auto_approve("fresh Passwords connection");
                    }
                    let number = link.connection();
                    self.attach_passwords(link);
                    if self.passwords.direct.is_none() {
                        return Err(invalid());
                    }
                    self.parent()?.online(Role::Server, number)
                }
            }
            Control::Change(x, Phase::Begin, None) => self.prepare_passwords(x),
            Control::Change(x, Phase::Replace, record) => self.replace_passwords(x, record),
            Control::Change(x, Phase::Commit, None) => self.commit_passwords(x),
            Control::Change(x, Phase::Abort, None) => {
                if self.passwords.pending.as_ref().is_some_and(|p| p.exchange == x) {
                    self.discard_passwords_reload("session cancelled reload");
                }
                Ok(())
            }
            _ => Err(invalid()),
        }
    }
}
