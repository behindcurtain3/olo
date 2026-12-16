use std::{
    collections::HashMap,
    os::fd::OwnedFd,
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use super::{DEST, MANAGER, PATH};

const HANG_GUARD: Duration = Duration::from_secs(75);

struct FakeLid {
    closed: Arc<AtomicBool>,
    first: AtomicBool,
    fail: Arc<AtomicBool>,
    read: mpsc::Sender<()>,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl FakeLid {
    #[zbus(property)]
    fn lid_closed(&self) -> zbus::fdo::Result<bool> {
        if self.first.swap(false, Ordering::SeqCst) || self.fail.load(Ordering::SeqCst) {
            return Err(zbus::fdo::Error::Failed("lid not ready".into()));
        }
        let closed = self.closed.load(Ordering::SeqCst);
        self.read.send(()).unwrap();
        Ok(closed)
    }
}

// Close the signal iterator and join the watcher before the private bus
// shuts down, even if an assertion fails.
struct Watch {
    connection: zbus::blocking::Connection,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.connection.clone().close();
        if let Err(panic) = self.thread.take().unwrap().join()
            && !std::thread::panicking()
        {
            std::panic::resume_unwind(panic);
        }
    }
}

#[test]
fn follows_the_lid_without_accessing_the_host_bus() {
    let dir = crate::test_dir::with_limit("lid-", 103);
    let address = format!("unix:path={}", dir.path().join("bus").display());
    std::thread::scope(|scope| {
        let (stop, stopped) = async_channel::bounded::<()>(1);
        let (listening, ready) = mpsc::channel();
        let socket = &address;
        scope.spawn(move || {
            async_io::block_on(async {
                let mut bus = olo_bus::bus::Bus::for_address(Some(socket)).await.unwrap();
                listening.send(()).unwrap();
                futures_lite::future::or(bus.run(), async {
                    let _ = stopped.recv().await;
                    Ok(())
                })
                .await
                .unwrap();
                bus.cleanup().await.unwrap();
            });
        });
        ready.recv_timeout(HANG_GUARD).expect("private bus startup");

        let lid = Arc::new(AtomicBool::new(true));
        let fail = Arc::new(AtomicBool::new(false));
        let (read, reads) = mpsc::channel();
        let server = zbus::blocking::connection::Builder::address(address.as_str())
            .unwrap()
            .name(DEST)
            .unwrap()
            .serve_at(PATH, FakeLid { closed: lid.clone(), first: AtomicBool::new(true), fail: fail.clone(), read })
            .unwrap()
            .build()
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let (again_tx, again_rx) = mpsc::channel::<()>();
        let client = zbus::blocking::connection::Builder::address(address.as_str()).unwrap().build().unwrap();
        let watcher = super::watch_lid_on(
            client.clone(),
            move |closed| {
                let _ = tx.send(closed);
            },
            move || {
                let _ = again_tx.send(());
            },
        )
        .unwrap();
        let watch = Watch { connection: client, thread: Some(watcher) };
        assert!(rx.recv_timeout(HANG_GUARD).expect("already closed when the first read failed"));
        reads.recv_timeout(HANG_GUARD).unwrap();

        // Wait until the watcher has read the repeated state before opening the lid.
        // If it forwards the duplicate, the next message will still say closed.
        let properties = "org.freedesktop.DBus.Properties";
        let changed = HashMap::from([("LidClosed", zvariant::Value::from(true))]);
        server.emit_signal(None::<&str>, PATH, properties, "PropertiesChanged", &(MANAGER, changed, Vec::<String>::new())).unwrap();
        reads.recv_timeout(HANG_GUARD).expect("read the repeated state");
        assert!(rx.try_recv().is_err(), "the repeated PropertiesChanged is not forwarded");
        lid.store(false, Ordering::SeqCst);
        let empty = HashMap::<&str, zvariant::Value>::new();
        server.emit_signal(None::<&str>, PATH, properties, "PropertiesChanged", &(MANAGER, empty, vec!["LidClosed"])).unwrap();
        assert!(!rx.recv_timeout(HANG_GUARD).expect("open after invalidation"));

        lid.store(true, Ordering::SeqCst);
        server.emit_signal(None::<&str>, PATH, MANAGER, "PrepareForSleep", &(false,)).unwrap();
        assert!(rx.recv_timeout(HANG_GUARD).expect("closed while asleep"));
        again_rx.recv_timeout(HANG_GUARD).expect("waking refreshes the lid switch");
        server.emit_signal(None::<&str>, PATH, MANAGER, "PrepareForSleep", &(false,)).unwrap();
        again_rx.recv_timeout(HANG_GUARD).expect("waking again refreshes the lid switch");
        assert!(rx.try_recv().is_err(), "the same lid state is not forwarded on waking");
        fail.store(true, Ordering::SeqCst);
        server.emit_signal(None::<&str>, PATH, MANAGER, "PrepareForSleep", &(false,)).unwrap();
        again_rx.recv_timeout(HANG_GUARD).expect("a failed wake read still refreshes the lid switch");
        assert!(rx.try_recv().is_err(), "no state is invented when the wake read fails");
        fail.store(false, Ordering::SeqCst);

        server.release_name(DEST).unwrap();
        lid.store(false, Ordering::SeqCst);
        server.request_name(DEST).unwrap();
        assert!(!rx.recv_timeout(HANG_GUARD).expect("open when the service returns"));
        again_rx.recv_timeout(HANG_GUARD).expect("logind returning refreshes the lid switch");
        server.release_name(DEST).unwrap();
        server.request_name(DEST).unwrap();
        again_rx.recv_timeout(HANG_GUARD).expect("the same state refreshes when the service returns");
        assert!(rx.try_recv().is_err(), "the same lid state is not forwarded when the service returns");
        drop(watch);
        drop(stop);
    });
}

type InhibitCall = (String, String, String, String);

struct FakeInhibit {
    calls: Arc<Mutex<Vec<InhibitCall>>>,
    peers: Arc<Mutex<Vec<UnixStream>>>,
    fail: Arc<AtomicBool>,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl FakeInhibit {
    #[zbus(name = "Inhibit")]
    fn inhibit(&self, what: String, who: String, why: String, mode: String) -> zbus::fdo::Result<zvariant::OwnedFd> {
        self.calls.lock().unwrap().push((what, who, why, mode));
        if self.fail.load(Ordering::SeqCst) {
            return Err(zbus::fdo::Error::Failed("logind is busy".into()));
        }
        let (ours, theirs) = UnixStream::pair().unwrap();
        theirs.set_nonblocking(true).unwrap();
        self.peers.lock().unwrap().push(theirs);
        Ok(zvariant::OwnedFd::from(OwnedFd::from(ours)))
    }
}

fn still_held(mut peer: &UnixStream) -> bool {
    use std::io::Read;
    matches!(peer.read(&mut [0u8; 1]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
}

// A concurrent fork or the bus dispatch thread may still be releasing
// its copy of the descriptor. Wait for EOF with the usual hang guard.
fn expect_release(mut peer: &UnixStream, why: &str) {
    use std::io::Read;
    peer.set_read_timeout(Some(HANG_GUARD)).unwrap();
    peer.set_nonblocking(false).unwrap();
    assert_eq!(peer.read(&mut [0u8; 1]).expect(why), 0, "{why}");
}

#[test]
fn lid_switch_holds_renews_after_failure_and_releases() {
    let dir = crate::test_dir::with_limit("lid-", 103);
    let address = format!("unix:path={}", dir.path().join("bus").display());
    std::thread::scope(|scope| {
        let (stop, stopped) = async_channel::bounded::<()>(1);
        let (listening, ready) = mpsc::channel();
        let socket = &address;
        scope.spawn(move || {
            async_io::block_on(async {
                let mut bus = olo_bus::bus::Bus::for_address(Some(socket)).await.unwrap();
                listening.send(()).unwrap();
                futures_lite::future::or(bus.run(), async {
                    let _ = stopped.recv().await;
                    Ok(())
                })
                .await
                .unwrap();
                bus.cleanup().await.unwrap();
            });
        });
        ready.recv_timeout(HANG_GUARD).expect("private bus startup");

        let calls = Arc::new(Mutex::new(Vec::new()));
        let peers = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(AtomicBool::new(false));
        let server = zbus::blocking::connection::Builder::address(address.as_str())
            .unwrap()
            .name(DEST)
            .unwrap()
            .serve_at(PATH, FakeInhibit { calls: calls.clone(), peers: peers.clone(), fail: fail.clone() })
            .unwrap()
            .build()
            .unwrap();
        let client = zbus::blocking::connection::Builder::address(address.as_str()).unwrap().build().unwrap();
        let called = || calls.lock().unwrap().len();
        let mut lid = super::LidSwitch::default();
        assert!(!lid.held());
        lid.sync_on(&client, false).unwrap();
        assert!(lid.held());
        assert_eq!(called(), 1);
        assert_eq!(calls.lock().unwrap()[0], ("handle-lid-switch".into(), "Olo".into(), "An external display is connected".into(), "block".into()));
        assert!(still_held(&peers.lock().unwrap()[0]));
        lid.sync_on(&client, false).unwrap();
        assert_eq!(called(), 1, "holding an already held switch asks logind once");
        fail.store(true, Ordering::SeqCst);
        assert!(lid.sync_on(&client, true).is_err());
        assert!(lid.held(), "a failed renewal keeps the old inhibitor");
        assert_eq!(called(), 2);
        assert_eq!(calls.lock().unwrap()[1].0, "handle-lid-switch");
        assert_eq!(calls.lock().unwrap()[1].3, "block");
        assert!(still_held(&peers.lock().unwrap()[0]), "the old inhibitor is still held");
        fail.store(false, Ordering::SeqCst);
        lid.sync_on(&client, true).unwrap();
        assert!(lid.held());
        assert_eq!(called(), 3);
        expect_release(&peers.lock().unwrap()[0], "a successful renewal drops the old inhibitor");
        assert!(still_held(&peers.lock().unwrap()[1]));
        lid.sync(false, false).unwrap();
        assert!(!lid.held(), "releasing drops the inhibitor without asking logind");
        assert_eq!(called(), 3, "releasing asks logind for nothing");
        expect_release(&peers.lock().unwrap()[1], "releasing drops the held fd");
        fail.store(true, Ordering::SeqCst);
        assert!(lid.sync_on(&client, false).is_err());
        assert!(!lid.held(), "a failed first take stays open for the retry");
        assert_eq!(called(), 4);
        fail.store(false, Ordering::SeqCst);
        lid.sync_on(&client, false).unwrap();
        assert!(lid.held());
        assert_eq!(called(), 5);
        assert!(still_held(&peers.lock().unwrap()[2]));
        drop(server);
        drop(stop);
    });
}
