//! The sign-in window has its own terminal and no saved state. Disposing
//! it drops the connection and the only copy of the reconnect key here.
use crate::{terminal_view::TerminalView, transport::ArmadaConn};
use olo_armada_proto::{CliKind, account_login::{Kind, MAX_BYTES}};
use olo_kit::{
    Child, Cx, Element, IntoElement as _, ParentElement as _, Styled as _, View, WindowOptions,
    div, metrics as m, open_window, px, widgets::{Button, StringView, button_row},
};
use std::{
    io,
    net::Shutdown,
    os::unix::net::UnixStream,
    rc::Rc,
    sync::{Arc, mpsc::{self, SyncSender}},
    thread,
};
use zeroize::Zeroizing;

type Bytes = Zeroizing<Vec<u8>>;
type Dial = Arc<dyn Fn() -> io::Result<UnixStream> + Send + Sync>;

struct Dialog {
    program: CliKind,
    dial: Dial,
    terminal: Child<TerminalView>,
    sender: Option<SyncSender<(Kind, Bytes)>>,
    phase: Kind,
    key: Option<Bytes>,
    epoch: u64,
    disconnected: bool,
}

#[derive(Clone)]
enum Msg {
    Incoming(u64, Kind, Bytes),
    Gone(u64),
    Send(Kind, Bytes),
    Again,
    Dismiss,
}

fn title(program: CliKind) -> String {
    olo_kit::tr!("Add {} Account", program.display_name())
}

fn options(program: CliKind) -> WindowOptions {
    WindowOptions { fixed: true, ..WindowOptions::new(title(program), 660., 120.).dialog().child().fits_content() }
}

// The reconnect key stays here. Providers supplies the current presence
// ticket for the same host and operator on every dial.
pub(super) fn open(program: CliKind, connection: impl Fn() -> Option<(Arc<ArmadaConn>, String)> + Send + Sync + 'static) {
    let dial = Arc::new(move || {
        let (conn, ticket) = connection().ok_or(io::ErrorKind::NotConnected)?;
        conn.open_login(ticket, program).map_err(|_| io::ErrorKind::NotConnected.into())
    });
    open_window(options(program), move |cx| Dialog::new(program, dial, cx));
}

impl Dialog {
    fn new(program: CliKind, dial: Dial, cx: &mut Cx<Self>) -> Self {
        let (typed, resized) = (cx.view_ref(), cx.view_ref());
        let terminal = cx.new_view(move |_| TerminalView::new(
            Some(Rc::new(move |bytes, _, wcx| typed.send(wcx, Msg::Send(Kind::Input, Zeroizing::new(bytes))))),
            Some(Rc::new(move |cols, rows, wcx| {
                let bytes = [cols.to_be_bytes(), rows.to_be_bytes()].concat();
                resized.send(wcx, Msg::Send(Kind::Size, Zeroizing::new(bytes)));
            })),
        ).without_debug_dump());
        let mut dlg = Self { program, dial, terminal, sender: None, phase: Kind::Start, key: None, epoch: 0, disconnected: false };
        dlg.connect(cx);
        dlg
    }

    fn connect(&mut self, cx: &mut Cx<Self>) {
        self.disconnect(cx);
        self.phase = Kind::Start;
        self.disconnected = false;
        let (epoch, dial, key, inbox) = (self.epoch, self.dial.clone(), self.key.clone(), cx.messenger());
        let (tx, rx) = mpsc::sync_channel::<(Kind, Bytes)>(16);
        self.sender = Some(tx);
        thread::spawn(move || {
            let _ = (|| -> io::Result<()> {
                let mut stream = dial()?;
                if let Some(key) = key {
                    Kind::Attach.send(&mut stream, &key)?;
                } else {
                    Kind::Start.send(&mut stream, &[])?;
                }
                let mut writer = stream.try_clone()?;
                thread::spawn(move || {
                    while let Ok((kind, bytes)) = rx.recv() {
                        if kind.send(&mut writer, &bytes).is_err() { break }
                    }
                    let _ = writer.shutdown(Shutdown::Both);
                });
                while let Ok((kind, bytes)) = Kind::read(&mut stream) {
                    inbox.send(Msg::Incoming(epoch, kind, bytes));
                }
                Ok(())
            })();
            inbox.send(Msg::Gone(epoch));
        });
    }

    fn disconnect(&mut self, cx: &mut Cx<Self>) {
        self.sender = None;
        self.epoch += 1;
        self.disconnected = self.key.is_some();
        self.terminal.update(cx, |term, cx| term.empty(cx));
    }

    fn queue(&mut self, kind: Kind, data: Bytes, cx: &mut Cx<Self>) {
        let Some(tx) = &self.sender else { return };
        let sent = if kind == Kind::Input {
            data.chunks(MAX_BYTES).all(|chunk| tx.try_send((kind, Zeroizing::new(chunk.to_vec()))).is_ok())
        } else {
            tx.try_send((kind, data)).is_ok()
        };
        if !sent { self.disconnect(cx); }
    }
}

impl View for Dialog {
    type Message = Msg;

    fn save_state(&mut self, _cx: &mut Cx<Self>) -> Option<String> {
        None
    }

    fn close_requested(&mut self, cx: &mut Cx<Self>) -> bool {
        self.queue(Kind::Cancel, Zeroizing::new(Vec::new()), cx);
        true
    }

    fn message(&mut self, message: Msg, cx: &mut Cx<Self>) {
        use Kind::*;
        match message {
            Msg::Incoming(epoch, kind, bytes) if epoch == self.epoch => match kind {
                Key => {
                    self.key = Some(bytes);
                    self.terminal.update(cx, |term, cx| term.load_content(&[], cx));
                    self.terminal.focus(cx);
                }
                Output => self.terminal.update(cx, |term, cx| term.write_vt(&bytes, cx)),
                Exited => {
                    self.phase = Exited;
                    cx.blur();
                }
                Standby | SaveFailed | NoAccount | AlreadyActive | InUse | Added => {
                    self.phase = kind;
                    self.terminal.update(cx, |term, cx| term.empty(cx));
                    if !matches!(kind, Standby | SaveFailed) {
                        self.key = None;
                        self.disconnect(cx);
                    }
                }
                _ => {}
            },
            Msg::Gone(epoch) if epoch == self.epoch => {
                self.disconnect(cx);
                if self.key.is_none() { self.phase = NoAccount; }
            }
            Msg::Send(kind, data) => self.queue(kind, data, cx),
            Msg::Again => self.connect(cx),
            Msg::Dismiss => cx.close_window(),
            _ => return,
        }
        cx.invalidate();
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        use Kind::*;
        let send = |kind| Msg::Send(kind, Zeroizing::new(Vec::new()));
        let cancel = |msg| Button::new("Cancel").on_click(cx.msg(msg));
        let mut col = div().w_full().flex().flex_col().gap(px(m::SPACING)).p(px(m::WINDOW_INSET));
        if !self.disconnected && matches!(self.phase, Start | Exited) {
            let mut buttons = button_row().child(cancel(send(Cancel)));
            let heading = if self.phase == Exited {
                buttons = buttons.child(Button::new("Save Account").default(true).on_click(cx.msg(send(Close))));
                "Sign-in ended"
            } else {
                "Signing in"
            };
            col = col.child(StringView::new(heading).bold(true))
                .child(div().h(px(256.)).w_full().child(self.terminal.element()))
                .child(buttons);
        } else {
            let close = || button_row().child(Button::new("Close").default(true).on_click(cx.msg(Msg::Dismiss)));
            let again = |dismiss, retry| button_row().child(cancel(dismiss))
                .child(Button::new("Try Again").default(true).on_click(cx.msg(retry)));
            let (title, detail, buttons) = if self.disconnected {
                ("The sign-in terminal disconnected.", "Reconnect before the sign-in expires to continue.",
                    button_row().child(cancel(Msg::Dismiss)).child(Button::new("Reconnect").default(true).on_click(cx.msg(Msg::Again))))
            } else {
                match self.phase {
                    SaveFailed => ("Account Pool couldn’t save this sign-in.", "Cancel discards the unsaved sign-in.", again(send(Cancel), send(Retry))),
                    Standby => ("Replace the sign-in for this standby account?", "Account Pool will discard the old sign-in. The account will stay on standby.",
                        crate::keep_or_go(cx, Button::new("Replace").on_click(cx.msg(send(Confirm))), "Cancel", send(Decline))),
                    AlreadyActive => ("This account is already active.", "Account Pool kept the existing sign-in.", close()),
                    InUse => ("A running program is using this account.", "The program keeps its account and continues working.", close()),
                    Added => ("Account added", "Running programs keep their current accounts.", close()),
                    NoAccount => ("No account added", "Try Again opens a new sign-in terminal.", again(Msg::Dismiss, Msg::Again)),
                    _ => unreachable!(),
                }
            };
            let (icon, accent) = if !self.disconnected && matches!(self.phase, AlreadyActive | Added) {
                ("info", crate::theme::palette().keyboard_navigation)
            } else {
                ("warning", olo_kit::widgets::WARNING_AMBER)
            };
            let body = vec![StringView::new(detail).wrap(true).into_element()];
            col = col.child(crate::beos_alert_card("private-login-outcome", icon, accent, title, body, buttons));
        }
        crate::dialog_csd_wrap(&title(self.program), "private-login", col.into_element(), cx)
    }
}

#[test]
fn private_bytes_never_go_with_a_window_on_move_or_reload() {
    use std::{sync::Mutex, time::Duration};
    const HANG_GUARD: Duration = Duration::from_secs(75);
    // TerminalView reads the dump setting once per process.
    #[cfg(debug_assertions)]
    if std::env::var_os("ARMADA_TEST_LOGIN_DUMP").is_none() {
        use tokio::io::AsyncReadExt as _;
        const TEST: &str = "private_login::private_bytes_never_go_with_a_window_on_move_or_reload";
        let home = crate::test_dir::TestDir::new("login");
        let dump = home.join("screen.json");
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", TEST])
            .env_clear().current_dir(&*home)
            .env("HOME", &*home).env("TMPDIR", &*home)
            .env("CODEX_HOME", home.join("codex")).env("CLAUDE_CONFIG_DIR", home.join("claude"))
            .env("XDG_RUNTIME_DIR", &*home)
            .env("ARMADA_TEST_LOGIN_DUMP", "1").env("OLO_ARMADA_TERM_DUMP", &dump)
            .stdout(std::process::Stdio::piped());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let mut child = command.spawn().unwrap();
            let mut stdout = child.stdout.take().unwrap();
            let mut report = String::new();
            let result = tokio::time::timeout(HANG_GUARD, async {
                stdout.read_to_string(&mut report).await.unwrap();
                child.wait().await.unwrap()
            }).await;
            let Ok(status) = result else {
                let _ = child.kill().await;
                panic!("{TEST} exceeded the 75 s hang guard");
            };
            assert!(status.success() && report.contains("1 passed"), "{TEST} did not pass in the child: {report}");
        });
        assert!(!dump.exists(), "the private terminal wrote a debug dump");
        return;
    }
    let _lint = olo_kit::lint::Lint::new();
    let (app, mut server) = UnixStream::pair().unwrap();
    server.set_read_timeout(Some(HANG_GUARD)).unwrap();
    let socket = Mutex::new(Some(app));
    let win = open_window(options(CliKind::Codex), move |cx| Dialog::new(CliKind::Codex,
        Arc::new(move || socket.lock().unwrap().take().ok_or(io::ErrorKind::NotConnected.into())), cx));
    assert_eq!(Kind::read(&mut server).unwrap().0, Kind::Start);
    let (tx, rx) = mpsc::channel();
    win.update(move |dlg, cx| {
        let epoch = dlg.epoch;
        dlg.message(Msg::Incoming(epoch, Kind::Key, Zeroizing::new(vec![7; 32])), cx);
        dlg.message(Msg::Incoming(epoch, Kind::Output, Zeroizing::new(b"fictional output".to_vec())), cx);
        dlg.message(Msg::Send(Kind::Input, Zeroizing::new(b"fictional input".to_vec())), cx);
        let shown = dlg.terminal.read(cx).copy_text().contains("fictional output");
        let private = dlg.save_state(cx).is_none();
        cx.after_flush(move |_| tx.send((shown, private)).unwrap());
    });
    assert_eq!(rx.recv_timeout(HANG_GUARD).unwrap(), (true, true));
    let (tx, rx) = mpsc::channel();
    win.update(move |dlg, cx| {
        dlg.message(Msg::Gone(dlg.epoch), cx);
        let cleared = !dlg.terminal.read(cx).copy_text().contains("fictional output");
        let detached = dlg.save_state(cx).is_none();
        tx.send((cleared, detached)).unwrap();
        cx.close_window();
    });
    loop {
        let (kind, bytes) = Kind::read(&mut server).unwrap();
        if kind == Kind::Size { continue }
        assert!(kind == Kind::Input && *bytes == b"fictional input");
        break;
    }
    assert_eq!(rx.recv_timeout(HANG_GUARD).unwrap(), (true, true));
}

#[test]
fn return_belongs_to_the_program_until_it_exits_then_saves_the_account() {
    use std::{sync::Mutex, time::Duration};
    const HANG_GUARD: Duration = Duration::from_secs(75);
    let _lint = olo_kit::lint::Lint::new();
    let (app, mut server) = UnixStream::pair().unwrap();
    server.set_read_timeout(Some(HANG_GUARD)).unwrap();
    let socket = Mutex::new(Some(app));
    let win = open_window(options(CliKind::Codex), move |cx| Dialog::new(CliKind::Codex,
        Arc::new(move || socket.lock().unwrap().take().ok_or(io::ErrorKind::NotConnected.into())), cx));
    assert_eq!(Kind::read(&mut server).unwrap().0, Kind::Start);
    for (phase, expected, command) in [
        (Kind::Key, vec!["Cancel"], Kind::Input),
        (Kind::Exited, vec!["Cancel", "Save Account"], Kind::Close),
    ] {
        let (tx, rx) = mpsc::channel();
        win.update(move |dlg, cx| {
            let bytes = if phase == Kind::Key { vec![7; 32] } else { Vec::new() };
            dlg.message(Msg::Incoming(dlg.epoch, phase, Zeroizing::new(bytes)), cx);
            cx.after_flush(move |_| tx.send(()).unwrap());
        });
        rx.recv_timeout(HANG_GUARD).unwrap();
        let buttons: Vec<_> = olo_kit::lint::nodes(&win).into_iter().filter(|n| n.role == "Button").filter_map(|n| n.name).collect();
        assert_eq!(buttons, expected);
        let (tx, rx) = mpsc::channel();
        win.update(move |_, cx| tx.send(cx.headless_key("enter")).unwrap());
        rx.recv_timeout(HANG_GUARD).unwrap().recv_timeout(HANG_GUARD).unwrap();
        loop {
            let (kind, _) = Kind::read(&mut server).unwrap();
            if kind == Kind::Size { continue }
            assert_eq!(kind, command);
            break;
        }
    }
    win.update(|_, cx| cx.close_window());
}
