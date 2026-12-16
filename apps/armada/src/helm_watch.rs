//! One reader per capable connection. The window takes the latest revision
//! of each project in a single message, even if rendering fell behind.
use super::*;
use olo_armada_proto::helm::{Frame, Host, MAX_FRAME, Project, VERSION};
use std::io::{BufRead, BufReader, Read};
use std::os::unix::net::UnixStream;
use std::sync::{Condvar, Mutex};

#[derive(Default)]
pub(crate) struct Book {
    pub epoch: String,
    pub live: bool,
    pub failed: bool,
    pub last: i64,
    pub host: Host,
    pub projects: Vec<Arc<Project>>,
}

impl Book {
    fn apply(&mut self, change: Batch) {
        if change.replace {
            self.projects.clear();
            self.epoch = change.epoch;
        }
        if let Some(host) = change.host {
            self.host = host;
        }
        self.failed = change.failed;
        self.live = !change.lost && !change.failed;
        if change.last != 0 {
            self.last = change.last;
        }
        // Keep the order of surviving projects. Only insertions need sorting.
        let mut rows = change.rows;
        self.projects.retain_mut(|p| match rows.remove(&p.tree) {
            None => true,
            Some(None) => false,
            Some(Some(new)) => {
                *p = new;
                true
            }
        });
        for new in rows.into_values().flatten() {
            self.projects.push(new);
        }
        if change.replace {
            self.projects.sort_by(|a, b| a.name.cmp(&b.name).then(a.tree.cmp(&b.tree)));
        }
        if !self.live {
            self.clear_private();
        }
    }

    pub fn clear_private(&mut self) {
        self.live = false;
        self.host = Host::default();
        for p in &mut self.projects {
            *p = Arc::new(Project { tree: p.tree.clone(), name: p.name.clone(), ..Default::default() });
        }
    }
}

#[derive(Default)]
struct Batch {
    epoch: String,
    queued: bool,
    replace: bool,
    lost: bool,
    failed: bool,
    last: i64,
    host: Option<Host>,
    rows: BTreeMap<String, Option<Arc<Project>>>,
}

impl Batch {
    fn include(&mut self, frame: Frame) {
        if frame.cursor == 0 {
            self.epoch = frame.epoch;
            self.replace = true;
            self.rows.clear();
        }
        self.lost = false;
        self.failed = false;
        self.last = olo_armada_proto::now_ms();
        if frame.host.is_some() {
            self.host = frame.host;
        }
        for tree in frame.removed {
            self.rows.insert(tree, None);
        }
        for mut project in frame.projects {
            // Hosts can report every unread failure. Only a job still
            // asking for input belongs in the queue. Activity stays intact.
            let mut seen = HashSet::new();
            project.requests.retain(|n| !matches!(n.target, Target::Job { failed: true, .. }) && seen.insert(n.target.clone()));
            self.rows.insert(project.tree.clone(), Some(Arc::new(project)));
        }
    }
}

#[derive(Default)]
struct Mail {
    stopped: bool,
    socket: Option<UnixStream>,
    batch: Batch,
}

#[derive(Default)]
pub(crate) struct Watch {
    mail: Arc<Mutex<Mail>>,
    stop: Arc<Condvar>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut m = self.mail.lock().unwrap();
        m.stopped = true;
        self.stop.notify_one();
        if let Some(socket) = m.socket.take() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}

impl Watch {
    pub fn start(id: String, generation: u64, conn: Arc<ArmadaConn>, version: u8, to: olo_kit::Messenger<Msg>) -> Option<Self> {
        if version < VERSION {
            return None;
        }
        let watch = Self::default();
        let stop = watch.stop.clone();
        let mail = watch.mail.clone();
        let post = move |frame: Option<Frame>, failed| {
            let mut m = mail.lock().unwrap();
            if m.stopped {
                return false;
            }
            if let Some(frame) = frame {
                m.batch.include(frame);
            } else {
                m.batch.lost = true;
                m.batch.failed = failed;
            }
            if !std::mem::replace(&mut m.batch.queued, true) {
                drop(m);
                to.send(Msg::Helm(Message::Received(id.clone(), generation)));
            }
            true
        };
        let mail = watch.mail.clone();
        std::thread::spawn(move || {
            let mut restarts = 0;
            loop {
                if mail.lock().unwrap().stopped {
                    break;
                }
                if let Ok(socket) = conn.open_helm() {
                    let mut m = mail.lock().unwrap();
                    if m.stopped {
                        break;
                    }
                    m.socket = socket.try_clone().ok();
                    if m.socket.is_some() {
                        drop(m);
                        receive(socket, |frame| {
                            if frame.cursor != 0 {
                                restarts = 0;
                            }
                            post(Some(frame), false)
                        });
                        mail.lock().unwrap().socket.take();
                    }
                }
                // A gap or a restarted host needs a new snapshot. If that
                // fails too, wait for Reconnect or a new host generation.
                // A peer that repeatedly closes right after the listing must
                // not keep us dialing forever without making progress.
                let failed = restarts >= 3;
                if !post(None, failed) || failed {
                    break;
                }
                // Give a restarting daemon time to bind its socket. Closing the
                // host wakes this wait immediately, even on the last retry.
                let delay = std::time::Duration::from_millis(250 << restarts);
                let (m, _) = stop.wait_timeout_while(mail.lock().unwrap(), delay, |m| !m.stopped).unwrap();
                if m.stopped {
                    break;
                }
                restarts += 1;
            }
        });
        Some(watch)
    }

    pub fn take(&self, book: &mut Book) {
        let batch = std::mem::take(&mut self.mail.lock().unwrap().batch);
        if batch.queued {
            book.apply(batch);
        }
    }
}

fn receive(socket: UnixStream, mut accept: impl FnMut(Frame) -> bool) {
    let _ = socket.set_read_timeout(Some(crate::transport::CONNECT_WAIT));
    let mut lines = BufReader::new(socket);
    let mut line = Vec::new();
    let mut epoch = String::new();
    for cursor in 0..u64::MAX {
        line.clear();
        let mut input = (&mut lines).take(MAX_FRAME as u64);
        if input.read_until(b'\n', &mut line).is_err() || line.last() != Some(&b'\n') {
            return;
        }
        let Ok(frame) = serde_json::from_slice::<Frame>(&line) else { return };
        if cursor == 0 {
            if frame.host.is_none() || frame.epoch.is_empty() || !frame.removed.is_empty() {
                return;
            }
            epoch.clone_from(&frame.epoch);
            let _ = lines.get_ref().set_read_timeout(None);
        }
        if frame.cursor != cursor || frame.epoch != epoch || !accept(frame) {
            return;
        }
    }
}
