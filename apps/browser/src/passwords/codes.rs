//! Phone routes both text messages and mail. Each empty, focused code
//! field gets a short-lived connection. Blurring it ends the watch.

use super::{Browser, Field, Msg, next_id};
use async_io::Async;
use futures_lite::{future, io::AsyncWriteExt};
use olo_kit::{Cx, Messenger, words::tr};
use olo_protocol::phone::{self, FromBrowser, PhoneState, Request, ToBrowser};
use std::{
    io,
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

struct Offer {
    id: u64,
    mail: bool,
    code: Zeroizing<String>,
    received: Instant,
}

pub struct Message {
    connection: u64,
    id: u64,
    offer: Option<Offer>,
}

pub(super) struct Waiting {
    connection: u64,
    replies: async_channel::Sender<FromBrowser>,
    offer: Option<Offer>,
}

impl Waiting {
    pub(super) fn listen(field: &Field, title: String, cx: &Cx<Browser>) -> Option<Self> {
        if !field.info.empty || field.info.app && !(field.info.sms || field.info.mail) {
            return None;
        }
        let host = url::Url::parse(&field.origin).ok()?.host_str()?.to_owned();
        let connection = next_id();
        let tab = phone::Waiting {
            tab: connection as i64,
            frame: field.ticket as i64,
            host,
            title,
            focused: true,
            active: true,
            front: true,
            declared: field.info.declared,
            digits: field.info.digits,
            by_text: field.info.sms,
            by_mail: field.info.mail,
            by_app: field.info.app,
            age: 0,
        };
        let (replies, out) = async_channel::bounded(16);
        let target = cx.messenger();
        std::thread::Builder::new()
            .name("Browser verification codes".into())
            .spawn(move || {
                let _ = async_io::block_on(watch(tab, connection, out, &target));
                target.send(Msg::Code(Message { connection, id: 0, offer: None }));
            })
            .ok()?;
        Some(Self { connection, replies, offer: None })
    }

    fn report(&self, id: u64, outcome: &str) {
        let _ = self.replies.try_send(FromBrowser::Outcome { id, outcome: outcome.into() });
    }

    pub(super) fn label(&self) -> Option<(u64, &'static str)> {
        let offer = self.offer.as_ref()?;
        Some((offer.id, if offer.mail { tr("Use Code from Mail") } else { tr("Use Code from Messages") }))
    }

    pub(super) fn dismiss(&mut self) {
        if let Some(offer) = self.offer.take() {
            self.report(offer.id, "dismissed");
        }
    }
}

async fn send(socket: &mut &Async<UnixStream>, message: &impl serde::Serialize) -> io::Result<()> {
    let mut json = serde_json::to_vec(message).map_err(io::Error::other)?;
    json.push(b'\n');
    socket.write_all(&json).await
}

async fn watch(mut field: phone::Waiting, connection: u64, out: async_channel::Receiver<FromBrowser>, target: &Messenger<Msg>) -> io::Result<()> {
    use futures_lite::io::AsyncReadExt;
    let socket = Async::<UnixStream>::connect(PhoneState::socket()).await?;
    if out.is_closed() {
        return Ok(());
    }
    let mut writer = &socket;
    let mut reader = &socket;
    let mut line = Zeroizing::new(Vec::new());
    let mut buf = Zeroizing::new([0u8; 4096]);
    let start = Instant::now();
    send(&mut writer, &Request::Browser { pid: std::process::id(), screen: None }).await?;
    send(&mut writer, &FromBrowser::Waiting { id: None, tabs: vec![field.clone()], now: false }).await?;
    loop {
        // Wait for either a message or the field closing. No timer wakes
        // this thread while the user is reading the page.
        let read = future::or(async { Err(out.recv().await) }, async { Ok(reader.read(&mut *buf).await) }).await;
        let count = match read {
            Err(Ok(report)) => {
                send(&mut writer, &report).await?;
                continue;
            }
            Err(Err(_)) | Ok(Ok(0)) => return Ok(()),
            Ok(result) => result?,
        };
        for piece in buf[..count].split_inclusive(|b| *b == b'\n') {
            if line.len() + piece.len() > 65536 {
                return Ok(());
            }
            line.extend_from_slice(piece);
            if !piece.ends_with(b"\n") {
                continue;
            }
            let event = serde_json::from_slice::<ToBrowser>(&line).map_err(io::Error::other)?;
            line.zeroize();
            match event {
                ToBrowser::Any { id } => {
                    field.age = start.elapsed().as_secs();
                    send(&mut writer, &FromBrowser::Waiting { id: Some(id), tabs: vec![field.clone()], now: false }).await?;
                }
                ToBrowser::Code { id, tab, frame, code, mail, fill, .. } => {
                    let code = Zeroizing::new(code);
                    if tab != field.tab
                        || frame != field.frame
                        || fill
                        || id == 0
                        || field.digits.is_some_and(|n| n as usize != code.len())
                        || !(4..=12).contains(&code.len())
                        || !code.bytes().all(|b| b.is_ascii_alphanumeric())
                        || (field.by_text != field.by_mail && mail != field.by_mail)
                    {
                        send(&mut writer, &FromBrowser::Outcome { id, outcome: "gone".into() }).await?;
                        continue;
                    }
                    let offer = Offer { id, mail, code, received: Instant::now() };
                    target.send(Msg::Code(Message { connection, id, offer: Some(offer) }));
                }
                ToBrowser::Gone { id } => {
                    target.send(Msg::Code(Message { connection, id, offer: None }));
                }
                ToBrowser::Link { mut url, .. } => url.zeroize(),
            }
        }
        buf[..count].zeroize();
    }
}

pub(super) struct Receipt {
    replies: async_channel::Sender<FromBrowser>,
    id: u64,
}
impl Receipt {
    pub(super) fn filled(self) {
        let _ = self.replies.try_send(FromBrowser::Outcome { id: self.id, outcome: "filled".into() });
    }
}

impl Browser {
    pub fn receive_code(&mut self, message: Message, cx: &mut Cx<Self>) {
        let Message { connection, id, offer } = message;
        let active = self.can_fill(false) && cx.is_window_active() && self.page.focus.is_focused(cx);
        let list = &mut self.tab_mut().login.suggestions;
        let Some(phone) = list.phone.as_mut().filter(|w| w.connection == connection) else { return };
        if let Some(next) = offer {
            if !active || list.dismissed {
                phone.report(id, "gone");
                return;
            }
            if phone.offer.as_ref().is_some_and(|o| o.id == id) {
                return;
            }
            phone.dismiss();
            phone.offer = Some(next);
            phone.report(id, "shown");
            cx.after_do(Duration::from_secs(120), move |v, cx| {
                v.receive_code(Message { connection, id, offer: None }, cx);
            });
        } else if id == 0 {
            list.phone = None;
        } else if phone.offer.as_ref().is_some_and(|o| o.id == id) {
            phone.offer = None;
        } else {
            return;
        }
        self.show_suggestions(cx);
    }

    pub(super) fn take_message_code(&mut self, id: u64) -> Option<(Zeroizing<String>, Receipt)> {
        let phone = self.tab_mut().login.suggestions.phone.as_mut()?;
        if !phone.offer.as_ref().is_some_and(|o| o.id == id && o.received.elapsed() < Duration::from_secs(120)) {
            return None;
        }
        let offered = phone.offer.take()?;
        Some((offered.code, Receipt { replies: phone.replies.clone(), id }))
    }
}
