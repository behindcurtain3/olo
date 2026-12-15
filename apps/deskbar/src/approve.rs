//! Approving requests without asking, for a while (app_server's
//! approve.rs): the key's menu, which is in the Olo menu too, and the
//! window that turns it on, which takes the account password (Terminal
//! answers sudo with it, so Touch ID can't stand in for it).

use olo_kit::{
    Child, ClickEvent, Cx, Element, FocusHandle, InteractiveElement as _, IntoElement as _, KeyDownEvent, Menu, ParentElement as _, Styled as _, View, WindowHandle, WindowOptions, div, metrics as m,
    px,
    widgets::{self, AlertFrame, Button, Conversation, ConversationField, MenuField, TextControl, TextField, TextFieldEvent, button_row, paragraph, text_field},
};
use olo_protocol::{ClientError, ClockSettings, Request};
use std::{
    os::unix::net::UnixStream,
    sync::{Arc, OnceLock},
};
use zeroize::Zeroize;

use crate::status;

pub use olo_kit::timed_approval::LENGTHS;

const WIDTH: f32 = 420.0;
const ICON: &str = "key";
const TITLE: &str = "Approve Without Asking";
const MESSAGE: &str = "Olo gives sudo your password in Terminal and lets people and agents unlock Passwords and use op without asking. A quiet notification shows each use. Approval ends when time runs out, the screen locks or the computer sleeps.";
/// Text column: the alert's width less its stripe, icon and margins.
const COLUMN: f32 = WIDTH - widgets::ALERT_TEXT_X - m::WINDOW_INSET;

fn approval_window() -> WindowOptions {
    WindowOptions::alert(TITLE, WIDTH, 120.0)
}

/// "12 min", "3 h 5 min": what is left until `until` (seconds since the
/// epoch).
pub fn left(until: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let minutes = until.saturating_sub(now).div_ceil(60).max(1);
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => olo_kit::tr!("{} h {} min", h, m),
    }
}

/// The key keeps the reason until the user turns approval on again.
/// Only the change that ended approval calls for a notification.
#[derive(Default)]
pub struct Status {
    pub until: Option<u64>,
    rejected: bool,
}

fn rejection() -> &'static str {
    olo_kit::words::tr("The saved password was rejected. Olo will ask for approval again.")
}

impl Status {
    pub fn update(&mut self, until: Option<u64>, rejected: bool) -> Option<olo_kit::notify::Note> {
        self.until = until;
        if until.is_some() {
            self.rejected = false;
        } else if rejected {
            self.rejected = true;
            let mut note = olo_kit::notify::Note::new(olo_kit::words::tr("Security")).body(rejection()).icon(ICON);
            note.silent = true;
            return Some(note);
        }
        None
    }

    pub fn tip(&self, clock: &ClockSettings) -> String {
        match self.until {
            Some(t) => olo_kit::tr!("Approving without asking: {} left (until {})", left(t), status::time_of_day(t, clock)),
            None if self.rejected => rejection().into(),
            None => olo_kit::words::tr("Approve requests without asking, for a while").into(),
        }
    }
}

/// The key's menu: how long (with the password, unless it is on already,
/// when only the length changes), or ask again.
pub fn menu(until: Option<u64>, clock: &ClockSettings) -> Menu {
    let mut menu = Menu::new(TITLE);
    for (label, _, minutes) in LENGTHS {
        let label = if until.is_some() { label.to_owned() } else { format!("{label}…") };
        menu = menu.item(label, format!("approve:{minutes}"));
    }
    let label = match until {
        Some(t) => olo_kit::tr!("Ask Again ({} left, until {})", left(t), status::time_of_day(t, clock)),
        None => olo_kit::words::tr("Ask Again").into(),
    };
    menu.separator().item(label, "approve:off").enabled(until.is_some()).separator().settings_item("security", "pref:security")
}

/// app_server's answer to turning it on.
pub struct Answer(pub Result<(), String>);

/// What the window is told.
pub enum Msg {
    /// Chosen again from the menu: that length, and the window forward.
    Choose(u32),
    Answer(Answer),
    /// A length picked in the window.
    Length(usize),
    Cancel,
    Submit,
}

// The window owns this request until the server answers. Closing
// it withdraws the request even if the password check is still running.
#[derive(Default)]
struct Pending(OnceLock<UnixStream>);

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(socket) = self.0.get() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// The window turning it on.
pub struct Ask {
    pending: Option<Arc<Pending>>,
    length: usize,
    conv: Conversation,
    field: Child<TextField>,
    focus: FocusHandle,
}

impl Ask {
    /// Opens the window, `minutes` chosen.
    pub fn open(minutes: u32) -> WindowHandle<Ask> {
        olo_kit::open_window(approval_window(), move |cx| {
            let ask = Self::new(minutes, cx);
            cx.activate_window();
            ask.field.focus(cx);
            ask
        })
    }

    fn new(minutes: u32, cx: &mut Cx<Self>) -> Self {
        let field = text_field(cx, |f| f.name("Password").password(true));
        cx.subscribe(&field, |a: &mut Ask, e: &TextFieldEvent, cx| match e {
            TextFieldEvent::Entered => a.submit(cx),
            _ => cx.invalidate(),
        });
        let mut conv = Conversation::default();
        conv.ask("Password".into(), false);
        let length = LENGTHS.iter().position(|l| l.2 == minutes).unwrap_or(1);
        Self { pending: None, length, conv, field, focus: FocusHandle::new() }
    }

    fn can_submit(&self, cx: &Cx<Self>) -> bool {
        self.conv.ready() && !self.field.read(cx).text().is_empty()
    }

    /// To app_server, which checks the password (on a thread here: that
    /// takes PAM a moment).
    fn submit(&mut self, cx: &mut Cx<Self>) {
        self.submit_with(cx, olo_protocol::Client::connect)
    }

    fn submit_with(&mut self, cx: &mut Cx<Self>, connect: impl FnOnce() -> Result<olo_protocol::Client, ClientError> + Send + 'static) {
        if !self.can_submit(cx) {
            return;
        }
        let password = self.field.read(cx).text().to_owned();
        self.field.update(cx, |f, cx| {
            f.clear_secret(cx);
            f.set_enabled(false, cx);
        });
        self.conv.sent();
        let minutes = LENGTHS[self.length].2;
        let me = cx.messenger();
        let request = Arc::new(Pending::default());
        let waiting = Arc::downgrade(&request);
        self.pending = Some(request);
        std::thread::spawn(move || {
            let mut req = Request::SetAutoApprove { minutes: Some(minutes), password: Some(password) };
            let answer = connect()
                .and_then(|mut c| {
                    // Hold a strong reference only to register the socket.
                    // The window can disappear even before connect returns.
                    waiting.upgrade().ok_or(ClientError::Closed)?.0.set(c.closer()?).map_err(|_| ClientError::Closed)?;
                    c.request(&req)
                })
                .map(|_| ())
                .map_err(|e| match e {
                    ClientError::Server(message) => message,
                    e => e.to_string(),
                });
            if let Request::SetAutoApprove { password: Some(p), .. } = &mut req {
                p.zeroize();
            }
            me.send(Msg::Answer(Answer(answer)));
        });
        cx.invalidate();
    }

    /// app_server answered: on (the window goes), or not (why, and the
    /// password asked for again).
    fn answer(&mut self, answer: Answer, cx: &mut Cx<Self>) {
        self.pending = None;
        match answer.0 {
            Ok(()) => self.close(cx),
            Err(mut e) => {
                // app_server sends this line alone or above PAM's notice.
                // PAM supplies its own wording and language.
                const REFUSAL: &str = "That password isn’t right.";
                if e.split('\n').next() == Some(REFUSAL) {
                    e.replace_range(..REFUSAL.len(), olo_kit::words::tr(REFUSAL));
                }
                if e == "Passwords isn’t connected. Reopen Passwords and try again." {
                    e = olo_kit::words::tr("Passwords isn’t connected. Reopen Passwords and try again.").into();
                } else if e == "Update Passwords and try again." {
                    e = olo_kit::words::tr("Update Passwords and try again.").into();
                } else if e == "Unlock Passwords and try again." {
                    e = olo_kit::words::tr("Unlock Passwords and try again.").into();
                }
                self.conv.error = e;
                self.conv.ask("Password".into(), false);
                self.field.update(cx, |f, cx| f.set_enabled(true, cx));
                self.field.focus(cx);
                cx.invalidate();
            }
        }
    }

    /// Closes the window (cancelled, or on): what was typed goes with it.
    fn close(&mut self, cx: &mut Cx<Self>) {
        self.pending = None;
        self.field.update(cx, |f, cx| f.clear_secret(cx));
        cx.close_window();
    }
}

impl View for Ask {
    type Message = Msg;

    fn message(&mut self, msg: Msg, cx: &mut Cx<Self>) {
        match msg {
            Msg::Choose(minutes) => {
                if let Some(i) = LENGTHS.iter().position(|l| l.2 == minutes) {
                    self.length = i;
                }
                cx.activate_window();
                cx.invalidate();
            }
            Msg::Answer(answer) => self.answer(answer, cx),
            Msg::Length(i) => {
                self.length = i;
                cx.invalidate();
            }
            Msg::Cancel => self.close(cx),
            Msg::Submit => self.submit(cx),
        }
    }

    /// The window is going: what was typed goes with it.
    fn window_closing(&mut self, cx: &mut Cx<Self>) {
        self.pending = None;
        self.field.update(cx, |f, cx| f.clear_secret(cx));
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let divider = TextControl::label_room("For:").max(TextControl::label_room("Password:"));
        let names: Vec<olo_kit::SharedString> = LENGTHS.iter().map(|l| l.1.into()).collect();
        let form = div()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .child(MenuField::new("approve-length", names, self.length).label("For:").divider(divider).width(COLUMN).enabled(!self.conv.checking).on_change(cx.msg_with(|i: &usize| Msg::Length(*i))))
            .child(ConversationField::new(cx, &self.conv, &self.field, divider));
        let can = self.can_submit(cx);
        // (The keyboard stays in the window: Return and Escape are its,
        // whatever was last clicked.)
        self.focus.focus_if_none(cx);
        div()
            .w_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|a: &mut Self, e: &KeyDownEvent, cx| {
                if e.keystroke.modifiers.modified() {
                    return;
                }
                match e.keystroke.key.as_str() {
                    "escape" => a.close(cx),
                    "enter" => a.submit(cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                AlertFrame::new(ICON)
                    .child(widgets::alert_title(TITLE))
                    .child(div().h(px(m::TIGHT)))
                    .child(paragraph(MESSAGE))
                    .child(div().h(px(m::SPACING)))
                    .child(form)
                    .child(div().h(px(m::SPACING)).flex_shrink_0())
                    .child(
                        button_row()
                            .child(Button::new("Cancel").on_click(cx.msg_with(|_: &ClickEvent| Msg::Cancel)))
                            .child(Button::new("Turn On").default(true).enabled(can).on_click(cx.msg_with(|_: &ClickEvent| Msg::Submit))),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olo_kit::lint::{Lint, assert_clean};

    #[test]
    fn lengths_are_what_app_server_takes() {
        for (_, _, minutes) in LENGTHS {
            assert!((5..=24 * 60).contains(&minutes));
        }
    }

    #[test]
    fn approval_translates_the_refusal_and_keeps_the_modules_words() {
        crate::test_language::in_language("de", || {
            let mut lint = Lint::new();
            for (reply, shown) in [
                ("That password isn’t right.", "Dieses Passwort stimmt nicht."),
                ("That password isn’t right.\nRetry in 8 minutes.", "Dieses Passwort stimmt nicht.\nRetry in 8 minutes."),
                ("That password isn’t right. Try later.", "That password isn’t right. Try later."),
            ] {
                let nodes = lint.tree_after(&approval_window(), |cx| Ask::new(15, cx), move |ask, cx| ask.answer(Answer(Err(reply.into())), cx));
                assert!(nodes.iter().any(|n| n.name.as_deref() == Some(shown)), "missing {shown:?}");
            }
        });
    }

    #[test]
    fn closing_deskbar_while_the_password_is_checked_withdraws_the_request() {
        use std::io::{BufRead, BufReader, Read};
        use std::os::{fd::AsRawFd, unix::net::UnixListener};

        const HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(75);

        crate::test_language::in_language("en", || {
            let dir = crate::test_dir::new("approve.");
            let path = dir.path().join("server");
            let listener = UnixListener::bind(&path).unwrap();
            let (done, closed) = std::sync::mpsc::channel();
            let mut lint = Lint::new();
            lint.tree_after(
                &approval_window(),
                |cx| Ask::new(15, cx),
                move |ask, cx| {
                    ask.field.update(cx, |field, cx| field.set_text("sample", cx));
                    ask.submit_with(cx, move || olo_protocol::Client::connect_to(&path));
                    let mut read = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
                    // SAFETY: listener owns the descriptor for the whole wait.
                    assert_eq!(unsafe { libc::poll(&mut read, 1, HANG_GUARD.as_millis() as i32) }, 1, "waiting for Deskbar to connect");
                    let (socket, _) = listener.accept().unwrap();
                    socket.set_read_timeout(Some(HANG_GUARD)).unwrap();
                    let mut reader = BufReader::new(socket);
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    assert!(matches!(serde_json::from_str::<Request>(&line), Ok(Request::SetAutoApprove { minutes: Some(15), .. })));
                    ask.window_closing(cx);
                    reader.get_ref().set_nonblocking(true).unwrap();
                    done.send(matches!(reader.read(&mut [0]), Ok(0))).unwrap();
                },
            );
            assert!(closed.recv().unwrap(), "Deskbar left the approval request open after Cancel");
        });
    }

    #[test]
    fn ui_lint_long_pam_messages() {
        let mut lint = Lint::new();
        for (kind, error, info, prompt) in [
            ("error", "The password service could not reach the directory server. Connect to the office network and try again when the account directory is available.", "", "Password:"),
            ("note", "", "Password approval is available only while this desktop stays unlocked. Choose how long to keep it on and enter your password to continue.", "Password:"),
            ("prompt", "", "", "Enter the password you use to unlock this desktop before approving Terminal and Passwords requests without asking:"),
        ] {
            let findings = lint.window(&approval_window(), move |cx| {
                let mut ask = Ask::new(15, cx);
                ask.conv.ask(prompt.into(), false);
                ask.conv.error = error.into();
                ask.conv.info = info.into();
                ask
            });
            assert_clean(kind, &findings);
        }
    }

    #[test]
    fn one_quiet_notice_and_a_reason_on_the_key_until_approval_resumes() {
        let mut approval = Status::default();
        let clock = ClockSettings::default();
        let plain = approval.tip(&clock);
        assert!(approval.update(Some(1), false).is_none());
        let notice = approval.update(None, true).expect("the password was rejected");
        assert!(notice.silent && !notice.body.is_empty() && notice.body != plain);
        assert!(approval.update(None, false).is_none(), "another power change repeated the notification");
        assert_eq!(approval.tip(&clock), notice.body);
        assert!(approval.update(Some(2), false).is_none());
        assert!(approval.update(None, false).is_none());
        assert_eq!(approval.tip(&clock), plain);
    }
}
