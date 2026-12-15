//! Drive the bus side of the notifier over socket pairs. The client makes
//! the Hello and AddMatch calls that peer connections skip.
use super::*;
use std::os::unix::net::UnixStream;
use zbus::blocking::connection::Builder;

// A deadlock guard only. Calls, replies and EOF order the assertions.
const GUARD: Duration = Duration::from_secs(30);

fn notifier(events: Events) -> (Notifier, mpsc::Receiver<UnixStream>) {
    let (sockets, incoming) = mpsc::channel();
    let (to, from) = mpsc::channel();
    std::thread::spawn(move || {
        serve(from, events, "Screenshot".into(), "olo-screenshot".into(), || {
            let (a, b) = UnixStream::pair()?;
            sockets.send(a).unwrap();
            Builder::async_io_unix_stream(b).build()
        });
    });
    (Notifier { to, next: Arc::new(AtomicU64::new(1)) }, incoming)
}

struct Bus {
    socket: UnixStream,
    conn: Connection,
    calls: mpsc::Receiver<zbus::Result<zbus::Message>>,
}

impl Bus {
    fn accept(incoming: &mpsc::Receiver<UnixStream>) -> Self {
        let socket = incoming.recv_timeout(GUARD).unwrap();
        let calls = Builder::async_io_unix_stream(socket.try_clone().unwrap()).server(zbus::Guid::generate()).unwrap().p2p().build_message_iterator().unwrap();
        let conn = Connection::from(&calls);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for call in calls {
                if tx.send(call).is_err() {
                    break;
                }
            }
        });
        let mut bus = Bus { socket, conn, calls: rx };
        let hello = bus.call("Hello");
        bus.conn.reply(&hello.header(), &":1.8").unwrap();
        bus
    }

    fn call(&mut self, name: &str) -> zbus::Message {
        let call = self.calls.recv_timeout(GUARD).unwrap().unwrap();
        assert_eq!(call.header().member().unwrap().as_str(), name);
        call
    }

    fn subscribe(&mut self) {
        let add = self.call("AddMatch");
        let rule = add.body().deserialize::<String>().unwrap();
        assert!(rule.contains(NAME) && rule.contains(PATH));
        self.conn.reply(&add.header(), &()).unwrap();
    }

    fn notify(&mut self, destination: &str, replaces: u32) -> zbus::Message {
        let note = self.call("Notify");
        assert_eq!(note.header().destination().unwrap().as_str(), destination);
        let body = note.body();
        let args = body.deserialize::<zbus::zvariant::Structure>().unwrap();
        assert_eq!(u32::try_from(&args.fields()[1]).unwrap(), replaces);
        note
    }

    fn answer(&mut self, sender: &str) {
        let note = self.notify(NAME, 0);
        self.conn.send(&zbus::Message::method_return(&note.header()).unwrap().sender(sender).unwrap().build(&7u32).unwrap()).unwrap();
    }

    fn signal(&self, sender: &str, member: &str, text: &str) {
        let msg = zbus::Message::signal(PATH, NAME, member).unwrap().sender(sender).unwrap().build(&(7u32, text)).unwrap();
        self.conn.send(&msg).unwrap();
    }

    fn disconnected(&mut self) {
        match self.calls.recv_timeout(GUARD) {
            Ok(Err(zbus::Error::InputOutput(_))) | Err(mpsc::RecvTimeoutError::Disconnected) => {}
            Ok(Ok(call)) => panic!("unexpected call on disconnect: {:?}", call.header().member()),
            other => panic!("expected disconnect, got {other:?}"),
        }
    }
}

// Keep reading after EOF so a cleanup call on the dead subscription
// is observable even when the kernel would normally discard it.
#[test]
fn bus_loss_retires_the_subscription_before_another_note() {
    let (events, heard) = mpsc::channel();
    let (notes, incoming) = notifier(Arc::new(move |e| events.send(e).unwrap()));
    let id = notes.show(None, Note::new("Saved"));
    let mut bus = Bus::accept(&incoming);
    bus.subscribe();
    bus.answer(":1.5");
    assert!(notes.sync(GUARD));
    bus.signal(":1.5", "ActivationToken", "old");
    bus.socket.shutdown(std::net::Shutdown::Write).unwrap();
    bus.disconnected();

    // A new bus can reuse both the sender name and the notification ID.
    notes.show(Some(id), Note::new("Saved again"));
    let mut new = Bus::accept(&incoming);
    new.subscribe();
    new.answer(":1.5");
    assert!(notes.sync(GUARD));
    new.signal(":1.5", "ActionInvoked", "copy");
    assert!(matches!(heard.recv_timeout(GUARD).unwrap(), NoteEvent::Action { id: i, token: None, .. } if i == id));
    drop(notes);
    new.disconnected();
    assert!(matches!(heard.recv_timeout(GUARD), Err(mpsc::RecvTimeoutError::Disconnected)), "the listener outlived its connection");
}

#[test]
fn refused_subscription_and_replacement_service() {
    let (events, heard) = mpsc::channel();
    let (notes, incoming) = notifier(Arc::new(move |e| events.send(e).unwrap()));
    let id = notes.show(None, Note::new("Saved"));
    let mut refused = Bus::accept(&incoming);
    let add = refused.call("AddMatch");
    refused.conn.reply_error(&add.header(), "org.freedesktop.DBus.Error.AccessDenied", &"denied").unwrap();
    assert!(!notes.sync(GUARD));
    refused.disconnected();

    // One subscription across all the service changes. Every owner
    // reuses number 7. Only the connection answering Notify can act.
    notes.show(Some(id), Note::new("Saved"));
    let mut bus = Bus::accept(&incoming);
    bus.subscribe();
    bus.answer(":1.5");
    for (old, new) in [(":1.5", ":1.6"), (":1.6", ":1.7")] {
        notes.show(Some(id), Note::new("Update"));
        let update = bus.notify(old, 7);
        bus.conn.reply_error(&update.header(), "org.freedesktop.DBus.Error.NameHasNoOwner", &"gone").unwrap();
        bus.answer(new);
        assert!(notes.sync(GUARD));
        bus.signal(old, "ActionInvoked", "delete");
        let unrelated = zbus::Message::signal("/other", NAME, "ActionInvoked").unwrap().sender(new).unwrap().build(&(7u32, "delete")).unwrap();
        bus.conn.send(&unrelated).unwrap();
        bus.signal(new, "ActionInvoked", "copy");
        assert!(matches!(heard.recv_timeout(GUARD).unwrap(), NoteEvent::Action { id: i, key, .. } if i == id && key == "copy"));
    }
    let closed = zbus::Message::signal(PATH, NAME, "NotificationClosed").unwrap().sender(":1.7").unwrap().build(&(7u32, 2u32)).unwrap();
    bus.conn.send(&closed).unwrap();
    assert!(matches!(heard.recv_timeout(GUARD).unwrap(), NoteEvent::Closed { id: i } if i == id));
    drop(notes);
    bus.disconnected();
    assert!(matches!(heard.recv_timeout(GUARD), Err(mpsc::RecvTimeoutError::Disconnected)));
}

#[test]
fn closing_during_a_callback_keeps_the_next_action() {
    let (events, heard) = mpsc::channel();
    let (resume, paused) = mpsc::channel();
    let paused = Mutex::new(paused);
    let (notes, incoming) = notifier(Arc::new(move |event| {
        let first = matches!(event, NoteEvent::Replied { .. });
        events.send(event).unwrap();
        if first {
            paused.lock().unwrap().recv_timeout(GUARD).unwrap();
        }
    }));
    let id = notes.show(None, Note::new("Message"));
    let mut bus = Bus::accept(&incoming);
    bus.subscribe();
    bus.answer(":1.5");
    assert!(notes.sync(GUARD));
    bus.signal(":1.5", "NotificationReplied", "hello");
    assert!(matches!(heard.recv_timeout(GUARD).unwrap(), NoteEvent::Replied { text, .. } if text == "hello"));

    // The reply to CloseNotification puts both signals in the reader's
    // queue before shutdown. Leave the first callback blocked until EOF.
    bus.signal(":1.5", "ActivationToken", "here");
    bus.signal(":1.5", "ActionInvoked", "open");
    notes.close(id);
    let close = bus.call("CloseNotification");
    bus.conn.reply(&close.header(), &()).unwrap();
    assert!(notes.sync(GUARD));
    drop(notes);
    bus.disconnected();
    resume.send(()).unwrap();
    assert!(matches!(heard.recv_timeout(GUARD).unwrap(), NoteEvent::Action { id: i, key, token: Some(t) } if i == id && key == "open" && t == "here"));
    assert!(matches!(heard.recv_timeout(GUARD), Err(mpsc::RecvTimeoutError::Disconnected)));
}
