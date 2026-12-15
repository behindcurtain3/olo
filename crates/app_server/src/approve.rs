//! Deskbar's Approve Without Asking lasts until the user turns it off,
//! the screen locks, time runs out or the password fails. Terminal can request
//! the password for sudo. Passwords checks whether approval is on.
//! For the session agent's unlock request, app_server answers polkit's
//! helper itself. Ending approval also cancels pending requests.

use std::{
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};

use olo_protocol::{
    Reply,
    passwords_link::{Key, Message},
};
use olo_system::polkit::HelperEvent;
use smithay::reexports::calloop::channel::{self, Event as ChannelEvent};
use tracing::{info, warn};
use zeroize::Zeroizing;

use crate::{
    ipc::Conn,
    state::{AnvilState, Backend},
};

/// The shortest and longest it can be on for, in minutes.
pub const SHORTEST: u32 = 5;
pub const LONGEST: u32 = 24 * 60;

pub struct AutoApprove {
    pub until: SystemTime,
    secret: Zeroizing<String>,
    unlocks: Vec<Unlock>,
}

impl AutoApprove {
    pub(super) fn suspend(self) -> Zeroizing<String> {
        // Dropping the unlocks cancels every waiting helper.
        self.secret
    }

    pub(super) fn resume(until: SystemTime, secret: Zeroizing<String>) -> Self {
        Self { until, secret, unlocks: Vec::new() }
    }
}

impl std::fmt::Debug for AutoApprove {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the password.
        f.debug_struct("AutoApprove").field("until", &self.until).finish_non_exhaustive()
    }
}

type Answer = Box<dyn Fn(Zeroizing<String>)>;

/// Every attempt owns one connection. Closing it cancels the helper.
/// Dropping the approval cancels all attempts, including on Ask Again.
struct Unlock {
    agent: Rc<Conn>,
    answer: Answer,
    answered: bool,
    finished: bool,
}

fn ask() -> Reply {
    Reply::Error { message: "Not approving without asking.".into() }
}

impl Drop for Unlock {
    fn drop(&mut self) {
        if !self.agent.is_dead() && !self.finished {
            self.agent.send(&ask());
        }
    }
}

type Checked = Result<(Zeroizing<String>, Option<Key>), String>;

pub(crate) struct Check {
    pub(crate) conn: Rc<Conn>,
    until: SystemTime,
    pair: Option<(u64, u64)>,
}

/// The deadline stays private until Passwords has applied this interval.
/// Only a transfer has no caller waiting for a reply.
pub(crate) struct Applying {
    approval: AutoApprove,
    caller: Option<Rc<Conn>>,
    expires: Instant,
}

const DISCONNECTED: &str = "Passwords isn’t connected. Reopen Passwords and try again.";
const LOCKED: &str = "Unlock Passwords and try again.";

pub(crate) const UPDATE: &str = "Update Passwords and try again.";

impl std::fmt::Debug for Check {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Check").field("until", &self.until).finish_non_exhaustive()
    }
}

fn session_child(conn: &Conn, name: &str) -> bool {
    let Some(pid) = conn.peer_pid() else { return false };
    if !conn.peer_is_ours(name) || !olo_xdg::session::real() {
        return false;
    }
    // The session launches both programs itself. A second invocation
    // of the same executable, including a self-test, is not its agent.
    let Some(session) = olo_xdg::session::display_session_pid() else { return false };
    // SAFETY: getppid and getuid have no preconditions.
    if unsafe { libc::getppid() != session || libc::getuid() == 0 } {
        return false;
    }
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return false };
    stat.rsplit_once(')').and_then(|(_, fields)| fields.split_whitespace().nth(1)?.parse::<i32>().ok()) == Some(session)
}

impl AutoApprove {
    pub(crate) fn cancel_unlock(&mut self, conn: &Rc<Conn>) {
        self.unlocks.retain(|u| !Rc::ptr_eq(&u.agent, conn));
    }

    fn unlock_event(&mut self, conn: &Rc<Conn>, now: SystemTime, locked: bool, event: HelperEvent) {
        let Some(index) = self.unlocks.iter().position(|u| Rc::ptr_eq(&u.agent, conn)) else { return };
        let pending = &mut self.unlocks[index];
        if !locked && now < self.until && conn.still_waiting() {
            match event {
                // A hidden field can also ask for a PIN or a one-time code.
                HelperEvent::Prompt { text, echo: false } if !pending.answered && text.trim() == "Password:" => {
                    pending.answered = true;
                    (pending.answer)(self.secret.clone());
                    return;
                }
                HelperEvent::Info(_) | HelperEvent::Error(_) => return,
                // A face or finger may already have satisfied PAM.
                // The helper has spent the cookie even without a prompt.
                HelperEvent::Done(true) => {
                    pending.finished = true;
                    conn.send(&Reply::Ok);
                }
                _ => {}
            }
        }
        self.unlocks.swap_remove(index);
    }
}

impl<B: Backend + 'static> AnvilState<B> {
    fn unavailable(&self) -> Reply {
        Reply::Error { message: if self.passwords.legacy() { UPDATE } else { DISCONNECTED }.into() }
    }

    /// `Request::SetAutoApprove`: the reply, or None when it comes later
    /// (once the password is checked).
    pub fn set_auto_approve(&mut self, minutes: Option<u32>, password: Option<String>, conn: Rc<Conn>) -> Option<Reply> {
        let password = password.map(Zeroizing::new);
        let Some(minutes) = minutes else {
            self.end_auto_approve("turned off");
            return Some(Reply::Ok);
        };
        if self.passwords_suspended() {
            return Some(ask());
        }
        let minutes = minutes.clamp(SHORTEST, LONGEST);
        let until = SystemTime::now() + Duration::from_secs(minutes as u64 * 60);
        if self.lock.locked() {
            return Some(Reply::Error { message: "The screen is locked.".into() });
        }
        self.auto_approve_tick();
        if let Some(a) = self.auto_approve.as_mut()
            && B::IS_SESSION
            && session_child(&conn, "olo-deskbar")
        {
            // Deskbar changes the length without another password check.
            a.until = until;
            self.cancel_check();
            info!(minutes, by = %conn.peer(), "approving without asking: for another while");
            self.power_changed();
            return Some(Reply::Ok);
        }
        let Some(password) = password.filter(|p| !p.is_empty()) else {
            return Some(Reply::Error { message: "Turning it on takes your password.".into() });
        };
        let Some(user) = olo_system::auth::current_user() else {
            return Some(Reply::Error { message: "Can't tell who you are.".into() });
        };
        let derive = self.needs_passwords(self.passwords.ready());
        if derive && self.passwords.binding().is_none() {
            return Some(self.unavailable());
        }
        let (tx, rx) = channel::channel();
        let worker = std::thread::Builder::new().name("approve check".into()).spawn(move || {
            let checked = olo_system::auth::check_password(&user, &password)
                .map_err(|e| match e {
                    olo_system::auth::AuthError::Denied(_) => "That password isn’t right.".to_owned(),
                    told @ olo_system::auth::AuthError::Told(..) => told.shown("That password isn’t right."),
                    e => e.to_string(),
                })
                .and_then(|()| {
                    let key = if derive {
                        let salt = olo_login_key::vault_salt(&olo_xdg::config_dir().join("passwords.vault")).map_err(|e| e.to_string())?;
                        Some(olo_login_key::vault_key(password.as_bytes(), salt))
                    } else {
                        None
                    };
                    Ok((password, key))
                });
            let _ = tx.send(checked);
        });
        if worker.is_err() {
            return Some(ask());
        }
        let check = self.begin_check(conn, until);
        let inserted = self.handle.insert_source(rx, move |event, _, state| match event {
            ChannelEvent::Msg(checked) => state.checked(&check, checked, SystemTime::now()),
            ChannelEvent::Closed if state.approving.as_ref().is_some_and(|c| Rc::ptr_eq(c, &check)) => state.cancel_check(),
            ChannelEvent::Closed => (),
        });
        if inserted.is_err() {
            self.approving = None;
            return Some(ask());
        }
        None
    }

    fn begin_check(&mut self, conn: Rc<Conn>, until: SystemTime) -> Rc<Check> {
        self.cancel_check();
        let check = Rc::new(Check { conn, until, pair: self.passwords.binding() });
        self.approving = Some(check.clone());
        check
    }

    pub(crate) fn cancel_check(&mut self) {
        self.cancel_delivery(DISCONNECTED);
        if let Some(check) = self.approving.take()
            && check.conn.still_waiting()
        {
            check.conn.send(&ask());
        }
    }

    fn checked(&mut self, check: &Rc<Check>, result: Checked, now: SystemTime) {
        if self.approving.as_ref().is_none_or(|a| !Rc::ptr_eq(a, check)) {
            return;
        }
        self.approving = None;
        if !check.conn.still_waiting() {
            return;
        }
        let until = check.until;
        let needs = self.needs_passwords(self.passwords.ready());
        check.conn.send(&match result {
            Ok(_) if self.lock.locked() || now >= until => ask(),
            Ok((_, ref key)) if needs && (key.is_none() || check.pair.is_none() || check.pair != self.passwords.binding()) => self.unavailable(),
            Ok((secret, key)) => {
                if let Some(status) = self.stop_approval("new password check")
                    && needs
                {
                    self.send_power_change(status);
                }
                let approval = AutoApprove::resume(until, secret);
                self.passwords.interval += 1;
                if needs {
                    let Some(key) = key else { return check.conn.send(&self.unavailable()) };
                    self.await_delivery(approval, Some(check.conn.clone()));
                    self.tell_passwords(Message::Approval(self.passwords.interval, key));
                    return;
                }
                self.auto_approve = Some(approval);
                self.power_changed();
                Reply::Ok
            }
            Err(message) => Reply::Error { message },
        });
    }

    /// A dormant agent has no open vault. It will ask for the interval
    /// when someone opens Passwords. Other managers never receive a key.
    pub(crate) fn needs_passwords(&self, awake: bool) -> bool {
        self.passwords_policy().olo && (self.settings.security.passwords.ssh_agent || awake)
    }

    pub(crate) fn await_delivery(&mut self, approval: AutoApprove, caller: Option<Rc<Conn>>) {
        let expires = Instant::now() + Duration::from_secs(15);
        self.passwords.applying = Some(Applying { approval, caller, expires });
    }

    pub(crate) fn resume_until(&self) -> Option<u64> {
        let pending = self.passwords.applying.as_ref()?;
        if pending.caller.is_some() {
            return None;
        }
        Some(pending.approval.until.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs())
    }

    pub(crate) fn cancel_delivery(&mut self, reason: &str) {
        let Some(pending) = self.passwords.applying.take() else { return };
        self.tell_passwords(Message::End(self.passwords.interval));
        if let Some(caller) = pending.caller {
            if caller.still_waiting() {
                caller.send(&Reply::Error { message: reason.into() });
            }
        } else {
            self.power_changed();
        }
    }

    pub(crate) fn delivered(&mut self, interval: u64, cycle: u64, opened: bool) {
        if interval != self.passwords.interval {
            return;
        }
        self.auto_approve_tick();
        let policy = self.passwords_policy();
        if !opened || policy.manual || policy.locked || !policy.olo || self.passwords.binding().is_none_or(|(_, current)| cycle != current) {
            self.cancel_delivery(LOCKED);
            return;
        }
        let Some(pending) = self.passwords.applying.take() else { return };
        self.auto_approve = Some(pending.approval);
        self.power_changed();
        if let Some(caller) = pending.caller {
            info!(by = %caller.peer(), "approving without asking");
            caller.send(&Reply::Ok);
        }
    }

    /// Drop the password and stop any helpers still waiting.
    pub fn end_auto_approve(&mut self, why: &str) {
        self.cancel_passwords_reload(why);
        if let Some(status) = self.stop_approval(why) {
            self.send_power_change(status);
        }
    }

    fn stop_approval(&mut self, why: &str) -> Option<olo_protocol::PowerStatus> {
        self.cancel_check();
        drop(self.auto_approve.take()?);
        self.tell_passwords(Message::End(self.passwords.interval));
        info!(why, "approving without asking: ended");
        Some(self.power_status())
    }

    /// Every power tick: its time is up.
    pub fn auto_approve_tick(&mut self) {
        if self.passwords.applying.as_ref().is_some_and(|p| Instant::now() >= p.expires || SystemTime::now() >= p.approval.until || p.caller.as_ref().is_some_and(|c| !c.still_waiting())) {
            self.cancel_delivery(DISCONNECTED);
        }
        if self.auto_approve.as_ref().is_some_and(|a| SystemTime::now() >= a.until) {
            self.end_auto_approve("time's up");
        }
    }

    pub fn auto_approve_until(&self) -> Option<u64> {
        self.auto_approve.as_ref().and_then(|a| a.until.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_secs())
    }

    /// Only the session agent knows the action behind the cookie.
    /// Neither the account nor the helper can be chosen over IPC.
    pub(crate) fn approve_unlock(&mut self, conn: &Rc<Conn>, cookie: &str) -> Option<Reply> {
        let handle = self.handle.clone();
        self.start_unlock(conn, || {
            if !B::IS_SESSION || !session_child(conn, "olo-polkit-agent") || cookie.is_empty() || cookie.contains(['\n', '\r', '\0']) {
                return None;
            }
            let (send, receive) = channel::channel();
            let helper = olo_system::polkit::Helper::start_for_session(cookie, move |event| {
                let _ = send.send(event);
            })
            .ok()?;
            let agent = conn.clone();
            handle
                .insert_source(receive, move |event, _, state| {
                    let event = match event {
                        ChannelEvent::Msg(event) => event,
                        ChannelEvent::Closed => HelperEvent::Unavailable,
                    };
                    if let Some(status) = state.unlock_reply(&agent, event) {
                        state.send_power_change(status);
                    }
                })
                .ok()?;
            Some(Box::new(move |answer| helper.respond(answer)))
        })
    }

    fn start_unlock(&mut self, conn: &Rc<Conn>, start: impl FnOnce() -> Option<Answer>) -> Option<Reply> {
        let Some(a) = self.auto_approve.as_mut() else { return Some(ask()) };
        if self.lock.locked() || SystemTime::now() >= a.until || a.unlocks.iter().any(|u| Rc::ptr_eq(&u.agent, conn)) {
            return Some(ask());
        }
        let Some(answer) = start() else { return Some(ask()) };
        a.unlocks.push(Unlock { agent: conn.clone(), answer, answered: false, finished: false });
        None
    }

    /// Only the first refusal can end approval. Dropping it also returns
    /// all the pending requests to their dialogs.
    fn unlock_reply(&mut self, agent: &Rc<Conn>, event: HelperEvent) -> Option<olo_protocol::PowerStatus> {
        let a = self.auto_approve.as_mut()?;
        if event == HelperEvent::Done(false) && a.unlocks.iter().any(|u| u.answered && Rc::ptr_eq(&u.agent, agent)) {
            // Retrying a stale password can lock the account.
            let mut status = self.stop_approval("polkit rejected the stored password")?;
            status.auto_approve_rejected = true;
            return Some(status);
        }
        a.unlock_event(agent, SystemTime::now(), self.lock.locked(), event);
        None
    }

    /// `Request::AutoApproveSecret`: the password, for Olo's Terminal only.
    pub fn auto_approve_secret(&self, conn: &Conn) -> Reply {
        let Some(a) = self.auto_approve.as_ref().filter(|a| SystemTime::now() < a.until) else {
            return Reply::Error { message: "Not approving without asking.".into() };
        };
        if !conn.peer_is_ours("olo-terminal") {
            warn!(by = %conn.peer(), "asked for the approval password: refused");
            return Reply::Error { message: "Only Terminal can have that.".into() };
        }
        Reply::Secret { password: a.secret.to_string() }
    }
}

#[test]
fn an_unlock_needs_the_live_approval_and_the_helpers_verdict() {
    use std::{cell::Cell, io::Read, os::unix::net::UnixStream};

    let now = SystemTime::UNIX_EPOCH;
    let until = now + Duration::from_secs(1);
    let prompts = Rc::new(Cell::new(0));
    let mut approval = AutoApprove { until, secret: Zeroizing::new(String::new()), unlocks: Vec::new() };
    let start = |a: &mut AutoApprove| {
        let (agent, peer) = Conn::test_pair();
        assert!(!session_child(&agent, "olo-polkit-agent"), "an unrelated process could request approval");
        let count = prompts.clone();
        let answer = Box::new(move |_: Zeroizing<String>| count.set(count.get() + 1));
        a.unlocks.push(Unlock { agent: agent.clone(), answer, answered: false, finished: false });
        (agent, peer)
    };
    let granted = |mut peer: UnixStream| {
        peer.set_nonblocking(true).unwrap();
        let mut reply = [0; 256];
        let n = peer.read(&mut reply).unwrap();
        matches!(serde_json::from_slice::<Reply>(&reply[..n]).unwrap(), Reply::Ok)
    };
    let password = || HelperEvent::Prompt { echo: false, text: "Password: ".into() };
    let (one, first) = start(&mut approval);
    let (two, second) = start(&mut approval);
    approval.cancel_unlock(&one);
    approval.unlock_event(&one, now, false, password());
    approval.unlock_event(&two, now, false, password());
    approval.unlock_event(&two, now, false, HelperEvent::Done(true));
    assert!(!granted(first) && granted(second));
    assert_eq!(prompts.get(), 1);

    let (closed, peer) = start(&mut approval);
    // PendingUnlock cancels through a second handle while the worker
    // still owns the first. A concurrent fork can also hold a copy.
    let cancel = peer.try_clone().unwrap();
    cancel.shutdown(std::net::Shutdown::Both).unwrap();
    approval.unlock_event(&closed, now, false, password());
    assert_eq!(prompts.get(), 1, "answered after the agent closed the connection");

    for (time, locked, event) in [
        (until, false, password()),
        (now, true, password()),
        (until, false, HelperEvent::Done(true)),
        (now, false, HelperEvent::Prompt { echo: true, text: "Password: ".into() }),
        (now, false, HelperEvent::Prompt { echo: false, text: "PIN: ".into() }),
        (now, false, HelperEvent::Unavailable),
    ] {
        let (agent, peer) = start(&mut approval);
        approval.unlock_event(&agent, time, locked, event);
        assert!(!granted(peer));
    }
    assert_eq!(prompts.get(), 1, "answered after expiry, on lock or at an unrelated prompt");
    for event in [password(), HelperEvent::Done(false)] {
        let (agent, peer) = start(&mut approval);
        approval.unlock_event(&agent, now, false, password());
        approval.unlock_event(&agent, now, false, event);
        assert!(!granted(peer));
    }
    assert_eq!(prompts.get(), 3, "sent a second answer");
    let (_, peer) = start(&mut approval);
    drop(approval);
    assert!(!granted(peer), "Ask Again left the agent waiting");
}

#[cfg(all(test, feature = "udev"))]
mod tests {
    use super::*;
    use crate::test_panels::{Rig, isolated};
    use olo_system::polkit::parse_helper_line;
    use std::{cell::Cell, io::Read};

    /// Drive the session's approval and its socket reply with helper lines.
    /// The stand-in counts answers without keeping any of them.
    fn conversation(case: &str, lines: &[&str], answers: usize, success: bool) {
        isolated(case, || {
            let mut rig = approving();
            let state = &mut rig.state;
            let (agent, mut peer) = Conn::test_pair();
            let count = Rc::new(Cell::new(0));
            let sent = count.clone();
            assert!(state.start_unlock(&agent, || Some(Box::new(move |_| sent.set(sent.get() + 1)))).is_none());
            let (other, _waiting) = Conn::test_pair();
            if !success {
                assert!(state.start_unlock(&other, || Some(Box::new(|_| {}))).is_none());
                assert!(state.unlock_reply(&other, parse_helper_line("PAM_PROMPT_ECHO_OFF Password: ").unwrap()).is_none());
            }
            let mut changes: Vec<_> = lines.iter().filter_map(|line| state.unlock_reply(&agent, parse_helper_line(line).unwrap())).collect();
            if !success {
                changes.extend(state.unlock_reply(&other, HelperEvent::Done(false)));
                assert_eq!(changes.len(), 1);
                assert!(changes[0].auto_approve_rejected && changes[0].auto_approve_until.is_none());
            } else {
                assert!(changes.is_empty());
            }
            assert!(!state.power_status().auto_approve_rejected, "a status query replayed the notice");
            peer.set_nonblocking(true).unwrap();
            let mut buf = [0; 256];
            let n = peer.read(&mut buf).unwrap();
            assert_eq!(matches!(serde_json::from_slice::<Reply>(&buf[..n]).unwrap(), Reply::Ok), success);
            assert_eq!(count.get(), answers);
            assert_eq!(state.power_status().auto_approve_until.is_some(), success);
            if !success {
                let (next, _peer) = Conn::test_pair();
                assert!(matches!(state.start_unlock(&next, || panic!("started another helper with a rejected password")), Some(Reply::Error { .. })));
            }
        });
    }

    #[test]
    fn a_success_without_a_prompt_finishes_the_unlock() {
        conversation("approve::tests::a_success_without_a_prompt_finishes_the_unlock", &["SUCCESS"], 0, true);
    }

    #[test]
    fn only_the_password_prompt_gets_an_answer() {
        conversation(
            "approve::tests::only_the_password_prompt_gets_an_answer",
            &["PAM_TEXT_INFO Place your finger on the reader", "PAM_ERROR_MSG Failed to match fingerprint", "PAM_PROMPT_ECHO_OFF Password: ", "SUCCESS"],
            1,
            true,
        );
    }

    #[test]
    fn a_rejected_password_ends_approval_before_the_next_unlock() {
        conversation("approve::tests::a_rejected_password_ends_approval_before_the_next_unlock", &["PAM_PROMPT_ECHO_OFF Password: ", "FAILURE"], 1, false);
    }

    fn approving() -> Rig {
        let mut rig = Rig::start();
        let until = SystemTime::UNIX_EPOCH + Duration::from_secs(i64::MAX as u64);
        rig.state.auto_approve = Some(AutoApprove { until, secret: Zeroizing::new("sample".to_owned()), unlocks: Vec::new() });
        rig
    }

    #[test]
    fn sleep_ends_approval_and_rejects_late_answers_even_without_a_lock() {
        isolated("approve::tests::sleep_ends_approval_and_rejects_late_answers_even_without_a_lock", || {
            for never in [true, false] {
                let mut rig = approving();
                let _locker = rig.locker();
                let state = &mut rig.state;
                state.settings.security.never_lock_by_itself = Some(never);
                let (caller, _peer) = Conn::test_pair();
                let check = state.begin_check(caller, SystemTime::UNIX_EPOCH + Duration::from_secs(600));
                let (guard, mut other) = std::os::unix::net::UnixStream::pair().unwrap();
                other.set_nonblocking(true).unwrap();
                let held = state.prepare_sleep(Some(guard));
                assert_eq!(state.lock.locked(), !never);
                assert_eq!(other.read(&mut [0]).ok(), never.then_some(0));
                assert_eq!(held.is_some(), !never);
                assert!(state.auto_approve_until().is_none(), "sleep kept approval");
                state.checked(&check, Ok((Zeroizing::new("sample".into()), None)), SystemTime::UNIX_EPOCH);
                assert!(state.auto_approve_until().is_none(), "a late reply restored approval");
            }
        });
    }

    #[test]
    fn only_deskbar_can_change_an_interval_without_a_password() {
        isolated("approve::tests::only_deskbar_can_change_an_interval_without_a_password", || {
            let mut rig = approving();
            let state = &mut rig.state;
            let before = state.auto_approve_until();
            let (other, _peer) = Conn::test_pair();
            assert!(matches!(state.set_auto_approve(Some(15), None, other), Some(Reply::Error { .. })));
            assert_eq!(state.auto_approve_until(), before);
        });
    }

    #[test]
    fn approval_stays_out_of_the_handover_files() {
        crate::test_panels::isolated_with_env("approve::tests::approval_stays_out_of_the_handover_files", &[("WAYLAND_DISPLAY", "sample")], || {
            let mut rig = approving();
            let state = &mut rig.state;
            let dir = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
            let file = dir.join("olo-handover-sample.json");
            let secret = dir.join("olo-handover-sample.secret");
            state.save_handover();
            let saved = secret.exists() || std::fs::read_to_string(&file).is_ok_and(|s| s.contains("approve_until"));
            state.end_auto_approve("test");
            std::fs::write(&file, r#"{"caffeinated":false,"caffeinated_lid":false,"approve_until":9223372036854775807}"#).unwrap();
            std::fs::write(&secret, "sample").unwrap();
            state.restore_handover();
            assert_eq!((saved, state.auto_approve_until(), secret.exists()), (false, None, false));
        });
    }

    #[test]
    fn an_approval_check_belongs_to_its_caller_and_attempt() {
        isolated("approve::tests::an_approval_check_belongs_to_its_caller_and_attempt", || {
            let mut rig = Rig::start();
            let state = &mut rig.state;
            let until = SystemTime::UNIX_EPOCH + Duration::from_secs(i64::MAX as u64);
            let now = SystemTime::UNIX_EPOCH;
            let success = || Ok((Zeroizing::new("sample".to_owned()), None));
            let (first, _waiting) = Conn::test_pair();
            let stale = state.begin_check(first.clone(), until);
            let (next, _also_waiting) = Conn::test_pair();
            let active = state.begin_check(next.clone(), until);
            state.checked(&stale, success(), now);
            assert!(state.auto_approve_until().is_none(), "the superseded check started approval");
            state.set_auto_approve(None, None, first.clone());
            state.checked(&active, success(), now);
            assert!(state.auto_approve_until().is_none(), "Ask Again was undone");
            let (caller, peer) = Conn::test_pair();
            let gone = state.begin_check(caller, until);
            drop(peer);
            state.checked(&gone, success(), now);
            assert!(state.auto_approve_until().is_none(), "the caller left");
            let retired = state.begin_check(next.clone(), until);
            state.ipc_closed(&next);
            state.checked(&retired, success(), now);
            assert!(state.auto_approve_until().is_none(), "the server closed the connection");
            let expired = state.begin_check(first.clone(), until);
            state.checked(&expired, success(), until);
            assert!(state.auto_approve_until().is_none(), "the deadline passed during the check");
            // With SSH off a deliberately dormant Passwords needs no key.
            state.settings.security.passwords.ssh_agent = false;
            let live = state.begin_check(first, until);
            state.checked(&live, success(), now);
            assert!(state.auto_approve_until().is_some(), "a fresh check did not start approval");
        });
    }

    #[test]
    fn deskbar_cannot_start_an_interval_that_passwords_has_never_seen() {
        use crate::passwords::next;
        use olo_protocol::passwords_link::Link;

        isolated("approve::tests::deskbar_cannot_start_an_interval_that_passwords_has_never_seen", || {
            let mut rig = Rig::start();
            let (server, peer) = Link::local_pair().unwrap();
            rig.state.attach_passwords(server);
            rig.state.settings.security.passwords.ssh_agent = true;
            let (owner, mut reply) = Conn::test_pair();
            let check = rig.state.begin_check(owner, SystemTime::UNIX_EPOCH + Duration::from_secs(i64::MAX as u64));
            // The worker started before Ready. Passwords has since learned
            // the current interval and will reject a decision for any other.
            peer.send(Message::Ready).unwrap();
            peer.send(Message::Check(olo_protocol::passwords_link::SYNC)).unwrap();
            assert!(matches!(next(&mut rig, &peer), Message::State(..)));
            assert!(matches!(next(&mut rig, &peer), Message::Sync { interval: 0, until: 0 }));
            rig.state.checked(&check, Ok((Zeroizing::new("sample".into()), None)), SystemTime::UNIX_EPOCH);
            assert!(rig.state.power_status().auto_approve_until.is_none(), "Deskbar advertised an unsent interval");
            reply.set_nonblocking(true).unwrap();
            let mut buf = [0; 512];
            let n = reply.read(&mut buf).unwrap();
            assert!(matches!(serde_json::from_slice::<Reply>(&buf[..n]).unwrap(), Reply::Error { .. }));
            // A peer that sends Ready and the previous release's Check
            // can still use screen proofs, but cannot confirm a new key.
            drop(peer);
            while rig.state.passwords.ready() {
                rig.step();
            }
            for connected in [false, true] {
                let (server, peer) = Link::local_pair().unwrap();
                if connected {
                    rig.state.attach_passwords(server);
                    peer.send(Message::Ready).unwrap();
                    peer.send(Message::Check(0)).unwrap();
                    assert!(matches!(next(&mut rig, &peer), Message::State(..)));
                    assert!(matches!(next(&mut rig, &peer), Message::Decision { request: 0, until: 0, .. }));
                }
                let (owner, mut reply) = Conn::test_pair();
                let check = rig.state.begin_check(owner, SystemTime::UNIX_EPOCH + Duration::from_secs(i64::MAX as u64));
                rig.state.checked(&check, Ok((Zeroizing::new("sample".into()), Some(Zeroizing::new([1; 49])))), SystemTime::UNIX_EPOCH);
                reply.set_nonblocking(true).unwrap();
                let n = reply.read(&mut buf).unwrap();
                let Reply::Error { message } = serde_json::from_slice::<Reply>(&buf[..n]).unwrap() else { panic!("advertised an unconfirmed interval") };
                assert_eq!(message, if connected { UPDATE } else { DISCONNECTED });
                assert!(rig.state.power_status().auto_approve_until.is_none());
            }
        });
    }

    #[test]
    fn a_replacement_in_the_same_process_must_identify_itself_again() {
        use crate::passwords::next;
        use olo_protocol::passwords_link::{Link, Role};

        isolated("approve::tests::a_replacement_in_the_same_process_must_identify_itself_again", || {
            let mut rig = Rig::start();
            let (a, server) = Link::local_pair().unwrap();
            let (b, app) = Link::local_pair().unwrap();
            let connect = |rig: &mut Rig, number| {
                Link::introduce(&a, &b, number).unwrap();
                rig.state.attach_passwords(server.accept(Role::Server).unwrap());
                app.accept(Role::Passwords).unwrap()
            };
            let old = connect(&mut rig, 1);
            old.send(Message::Ready).unwrap();
            assert!(matches!(next(&mut rig, &old), Message::State(..)));
            let peer = connect(&mut rig, 2);
            assert!(old.send(Message::Check(1)).is_err());
            let (owner, _waiting) = Conn::test_pair();
            let check = rig.state.begin_check(owner, SystemTime::UNIX_EPOCH + Duration::from_secs(i64::MAX as u64));
            rig.state.checked(&check, Ok((Zeroizing::new("sample".into()), Some(Zeroizing::new([1; 49])))), SystemTime::UNIX_EPOCH);
            assert!(matches!(peer.receive(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock), "a key arrived before Ready");
            peer.send(Message::Ready).unwrap();
            assert!(matches!(next(&mut rig, &peer), Message::State(..)));
        });
    }

    #[test]
    fn a_private_decision_ends_with_its_interval() {
        use crate::passwords::next;
        use olo_protocol::passwords_link::Link;

        isolated("approve::tests::a_private_decision_ends_with_its_interval", || {
            let mut rig = Rig::start();
            let (server, peer) = Link::local_pair().unwrap();
            rig.state.attach_passwords(server);
            peer.send(Message::Ready).unwrap();
            let Message::State(initial, _) = next(&mut rig, &peer) else { panic!("missing policy") };
            peer.send(Message::Check(olo_protocol::passwords_link::SYNC)).unwrap();
            assert!(matches!(next(&mut rig, &peer), Message::Sync { interval: 0, until: 0 }));
            let start = |rig: &mut Rig| {
                let (owner, _waiting) = Conn::test_pair();
                let until = SystemTime::UNIX_EPOCH + Duration::from_secs(i64::MAX as u64);
                let check = rig.state.begin_check(owner, until);
                let key = Zeroizing::new([1; 49]);
                rig.state.checked(&check, Ok((Zeroizing::new("sample".into()), Some(key))), SystemTime::UNIX_EPOCH);
                let Message::Approval(interval, key) = next(rig, &peer) else { panic!("missing approval") };
                assert!(*key == [1; 49]);
                assert!(rig.state.auto_approve_until().is_none());
                (interval, _waiting)
            };
            let (first, _first) = start(&mut rig);
            peer.send(Message::Applied { interval: first, cycle: initial, opened: true }).unwrap();
            peer.send(Message::Check(1)).unwrap();
            assert!(matches!(next(&mut rig, &peer), Message::Decision { request: 1, interval, until } if interval == first && until > 0));
            peer.send(Message::FileLock).unwrap();
            assert!(matches!(next(&mut rig, &peer), Message::End(id) if id == first));
            let Message::State(cycle, policy) = next(&mut rig, &peer) else { panic!("missing File Lock") };
            assert!(policy.manual, "File Lock did not keep the vault locked");
            peer.send(Message::ExplicitUnlock(cycle - 1)).unwrap();
            assert!(matches!(next(&mut rig, &peer), Message::State(c, p) if p.manual && c == cycle));
            peer.send(Message::Check(3)).unwrap();
            assert!(matches!(next(&mut rig, &peer), Message::Decision { request: 3, until: 0, .. }));
            assert!(rig.state.auto_approve_until().is_none());
            let (second, _second) = start(&mut rig);
            assert_ne!(first, second);
            peer.send(Message::ExplicitUnlock(cycle)).unwrap();
            let Message::State(current, p) = next(&mut rig, &peer) else { panic!("missing unlock") };
            assert!(!p.manual);
            peer.send(Message::Applied { interval: second, cycle: current, opened: true }).unwrap();
            peer.send(Message::Check(4)).unwrap();
            assert!(matches!(next(&mut rig, &peer), Message::Decision { request: 4, interval, until } if interval == second && until > 0));
            rig.state.auto_approve.as_mut().unwrap().until = SystemTime::UNIX_EPOCH;
            peer.send(Message::Check(2)).unwrap();
            assert!(matches!(next(&mut rig, &peer), Message::End(id) if id == second));
            assert!(matches!(next(&mut rig, &peer), Message::Decision { request: 2, until: 0, .. }));
            for how in ["refused", "wrong cycle", "Ask Again", "caller left"] {
                let (interval, client) = start(&mut rig);
                if how == "Ask Again" {
                    rig.state.end_auto_approve("Ask Again");
                }
                let _waiting = (how != "caller left").then_some(client);
                peer.send(Message::Applied { interval, cycle: if how == "wrong cycle" { current - 1 } else { current }, opened: how != "refused" }).unwrap();
                peer.send(Message::Check(5)).unwrap();
                assert!(matches!(next(&mut rig, &peer), Message::End(id) if id == interval), "{how}");
                assert!(matches!(next(&mut rig, &peer), Message::Decision { request: 5, until: 0, .. }), "{how}");
            }
            let _last = start(&mut rig);
            drop(peer);
            while rig.state.passwords.ready() {
                rig.step();
            }
            assert!(rig.state.auto_approve_until().is_none(), "approval survived a broken connection");
        });
    }

    fn control(rig: &mut Rig, parent: &olo_protocol::passwords_link::Link) -> olo_protocol::passwords_link::reload::Control {
        loop {
            match parent.control(olo_protocol::passwords_link::Role::Server) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => rig.step(),
                other => return other.expect("the server dropped the private reload"),
            }
        }
    }

    #[test]
    fn a_replacement_keeps_the_original_approval_deadline_and_file_lock() {
        use crate::passwords::{from_session, next};
        use olo_protocol::passwords_link::{
            Link, Role,
            reload::{Control, Exchange, Phase},
        };
        use std::os::fd::AsFd;
        isolated("approve::tests::a_replacement_keeps_the_original_approval_deadline_and_file_lock", || {
            for case in ["window", "failed reopen", "12.14.2", "dormant", "ssh", "manual", "expired"] {
                let manual = case == "manual";
                let expired = case == "expired";
                let ssh = matches!(case, "ssh" | "manual" | "expired");
                let (parent, server) = Link::local_pair().unwrap();
                let (other, passwords) = Link::local_pair().unwrap();
                from_session(server);
                let mut rig = approving();
                rig.state.passwords.interval = 7;
                if expired {
                    rig.state.auto_approve.as_mut().unwrap().until = SystemTime::UNIX_EPOCH;
                }
                rig.state.settings.security.passwords.ssh_agent = ssh;
                let original = rig.state.auto_approve.as_ref().unwrap().until;
                Link::introduce(&parent, &other, 4).unwrap();
                let direct = passwords.accept(Role::Passwords).unwrap();
                assert!(matches!(control(&mut rig, &parent), Control::Online(4)));
                if case != "dormant" {
                    direct.send(Message::Ready).unwrap();
                    assert!(matches!(next(&mut rig, &direct), Message::State(..)));
                }
                assert!(rig.state.auto_approve.is_none(), "the cold pair inherited an interval");
                rig.state.auto_approve = Some(AutoApprove::resume(original, Zeroizing::new("sample".to_owned())));
                if manual {
                    direct.send(Message::FileLock).unwrap();
                    assert!(matches!(next(&mut rig, &direct), Message::End(7)));
                    assert!(matches!(next(&mut rig, &direct), Message::State(_, p) if p.manual));
                }
                let x = Exchange { login: [3; 16], serial: 1, old: 4, new: 5, server: std::process::id() as i32, replacing: Role::Server };
                parent.change(Role::Server, x, Phase::Begin, None).unwrap();
                let packet = control(&mut rig, &parent);
                let Control::Change(y, Phase::Prepared, Some(record)) = packet else { panic!("no private record") };
                assert!(x == y && rig.state.auto_approve.is_none());
                drop(rig);
                let (parent, server) = Link::local_pair().unwrap();
                from_session(server);
                let mut rig = Rig::start();
                rig.state.settings.security.passwords.ssh_agent = ssh;
                let record = if case == "12.14.2" {
                    // The last release saved only File Lock and the manager
                    // before the interval, deadline and password.
                    let mut body = b"olo-app-server/passwords-reload/1\x00\x01".to_vec();
                    body.extend_from_slice(&7u64.to_le_bytes());
                    body.extend_from_slice(&i64::MAX.to_le_bytes());
                    body.extend_from_slice(&0u32.to_le_bytes());
                    body.extend_from_slice(b"sample");
                    x.record(Role::Server, &body, None).unwrap()
                } else {
                    record
                };
                parent.change(Role::Server, x, Phase::Replace, Some(record.as_fd())).unwrap();
                Link::introduce(&parent, &other, 5).unwrap();
                let fresh = passwords.accept(Role::Passwords).unwrap();
                assert!(matches!(control(&mut rig, &parent), Control::Change(y, Phase::Joined, None) if y == x));
                assert!(rig.state.auto_approve.is_none(), "approval began before Commit");
                parent.change(Role::Server, x, Phase::Commit, None).unwrap();
                fresh.send(Message::Ready).unwrap();
                let Message::State(cycle, p) = next(&mut rig, &fresh) else { panic!("missing replacement policy") };
                assert_eq!(p.manual, manual);
                if case == "dormant" {
                    assert_eq!(rig.state.auto_approve_until(), Some(i64::MAX as u64), "waited for a sleeping agent");
                    continue;
                }
                assert!(rig.state.auto_approve_until().is_none(), "{case} published the deadline before Passwords learned the interval");
                fresh.send(Message::Check(olo_protocol::passwords_link::SYNC)).unwrap();
                let Message::Sync { interval, until } = next(&mut rig, &fresh) else { panic!("missing interval") };
                if manual || expired {
                    assert_eq!(until, 0);
                } else {
                    assert_eq!((interval, until), (7, i64::MAX as u64));
                    assert!(rig.state.auto_approve_until().is_none(), "{case} published the deadline before the vault opened");
                    fresh.send(Message::Applied { interval, cycle, opened: case != "failed reopen" }).unwrap();
                    if case == "failed reopen" {
                        assert!(matches!(next(&mut rig, &fresh), Message::End(n) if n == interval));
                    }
                }
                let until = if case == "failed reopen" { 0 } else { until };
                fresh.send(Message::Check(2)).unwrap();
                assert!(matches!(next(&mut rig, &fresh), Message::Decision { request: 2, until: limit, interval: n } if limit == until && n == interval));
                if until == 0 {
                    assert!(rig.state.auto_approve.is_none());
                } else {
                    let a = rig.state.auto_approve.as_ref().unwrap();
                    assert!(a.until == original && a.secret.as_str() == "sample" && a.unlocks.is_empty());
                }
            }
        });
    }

    #[test]
    fn a_cancelled_passwords_upgrade_ends_the_visible_approval() {
        use crate::passwords::{from_session, next};
        use olo_protocol::passwords_link::{
            Link, Role,
            reload::{Control, Exchange, Phase},
        };
        isolated("approve::tests::a_cancelled_passwords_upgrade_ends_the_visible_approval", || {
            use olo_protocol::{Event, EventKind};
            use std::io::{BufRead, BufReader};
            for stop in ["abort", "error", "ask", "sleep"] {
                let (parent, server) = Link::local_pair().unwrap();
                let (other, passwords) = Link::local_pair().unwrap();
                from_session(server);
                let mut rig = Rig::start();
                rig.state.passwords.interval = 9;
                Link::introduce(&parent, &other, 1).unwrap();
                let direct = passwords.accept(Role::Passwords).unwrap();
                direct.send(Message::Ready).unwrap();
                assert!(matches!(next(&mut rig, &direct), Message::State(..)));
                assert!(matches!(control(&mut rig, &parent), Control::Online(1)));
                rig.state.auto_approve = Some(AutoApprove::resume(SystemTime::UNIX_EPOCH + Duration::from_secs(i64::MAX as u64), Zeroizing::new("sample".to_owned())));
                let x = Exchange { login: [4; 16], serial: 2, old: 1, new: 2, server: std::process::id() as i32, replacing: Role::Passwords };
                let (watcher, watch) = Conn::test_pair();
                watch.set_nonblocking(true).unwrap();
                rig.state.ipc.subscribe(&watcher, Some(vec![EventKind::Power]));
                assert!(rig.state.power_status().auto_approve_until.is_some());
                parent.change(Role::Server, x, Phase::Begin, None).unwrap();
                assert!(matches!(control(&mut rig, &parent), Control::Change(y, Phase::Prepared, None) if y == x));
                let mut watch = BufReader::new(watch);
                let mut line = String::new();
                assert_eq!(watch.read_line(&mut line).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
                let ended = if matches!(stop, "ask" | "sleep") {
                    parent.change(Role::Server, x, Phase::Replace, None).unwrap();
                    Link::introduce(&parent, &other, 2).unwrap();
                    let fresh = passwords.accept(Role::Passwords).unwrap();
                    assert!(matches!(control(&mut rig, &parent), Control::Change(y, Phase::Joined, None) if y == x));
                    if stop == "sleep" {
                        rig.state.settings.security.never_lock_by_itself = Some(true);
                        assert!(rig.state.prepare_sleep(Some(())).is_none());
                    } else {
                        let (caller, _peer) = Conn::test_pair();
                        assert!(matches!(rig.state.set_auto_approve(None, None, caller), Some(Reply::Ok)));
                    }
                    assert!(matches!(control(&mut rig, &parent), Control::Change(y, Phase::Abort, None) if y == x));
                    assert!(fresh.send(Message::Ready).is_err());
                    true
                } else {
                    if stop == "abort" {
                        parent.change(Role::Server, x, Phase::Abort, None).unwrap();
                    } else {
                        drop(parent);
                    }
                    loop {
                        match direct.receive() {
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => rig.step(),
                            packet => break matches!(packet, Ok(Message::End(9))),
                        }
                    }
                };
                watch.read_line(&mut line).expect("Deskbar still shows approval after cancellation");
                let Reply::Event { event: Event::PowerChanged { status } } = serde_json::from_str(&line).unwrap() else { panic!("missing power status") };
                assert!(status.auto_approve_until.is_none());
                assert!(ended, "Passwords missed End on its live connection");
            }
        });
    }
}
