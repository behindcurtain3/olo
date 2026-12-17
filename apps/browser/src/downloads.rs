//! Hub owns the files. Every window in its profile sees the same list.
//! Deskbar can block on D-Bus, so one worker sends the latest totals.

use olo_browser_engine::Download;
use olo_kit::{
    files,
    notify::{Note, NoteEvent, NoteKind, Notifier},
    words::tr,
};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, mpsc},
};
use zbus::zvariant::Value;

pub type List = Arc<BTreeMap<u64, Arc<Download>>>;

#[derive(Default)]
pub struct Transfers {
    current: Mutex<List>,
    worker: OnceLock<Option<Worker>>,
}

const RECENT: usize = 100;

// Earlier engine sets could save direction controls in a file name.
// Keep the actual path for Tracker and show the complete name to agents.
pub fn file_name(path: &str) -> String {
    let name = Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or_default();
    name.replace(|c: char| c.is_control() || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'), "_")
}

impl Transfers {
    pub fn snapshot(&self) -> List {
        self.current.lock().unwrap().clone()
    }

    pub fn update(&self, download: Download, public: bool) -> bool {
        let item = Arc::new(download);
        let mut list = self.current.lock().unwrap();
        let entries = Arc::make_mut(&mut list);
        let previous = entries.insert(item.download, item.clone());
        let changed = previous.is_none_or(|old| old.status != item.status);
        while entries.len() > RECENT {
            let Some(id) = entries.iter().find(|(_, d)| d.status > 1).map(|(id, _)| *id) else {
                break;
            };
            entries.remove(&id);
        }
        if public
            && (!item.restored || item.status <= 1)
            && let Some(worker) = self.worker.get_or_init(Worker::start)
        {
            let done = changed && crate::preferences::options().download_notifications && !item.restored && matches!(item.status, 2 | 4);
            worker.post(Progress::count(entries.values()), done.then_some(item));
        }
        changed
    }

    pub fn disconnected(&self) {
        *self.current.lock().unwrap() = List::default();
        if let Some(Some(worker)) = self.worker.get() {
            worker.post(Progress::default(), None);
        }
    }
}

#[derive(Default, PartialEq, Copy, Clone)]
struct Progress {
    active: i64,
    thousandths: Option<u16>,
}

impl Progress {
    fn count<'a>(downloads: impl Iterator<Item = &'a Arc<Download>>) -> Self {
        let (mut active, mut received, mut total) = (0, 0u128, Some(0u128));
        for item in downloads.filter(|d| d.status <= 1) {
            active += 1;
            total = total.zip(item.total).map(|(n, size)| n + u128::from(size));
            received += u128::from(item.received);
        }
        let thousandths = total.filter(|n| *n != 0).map(|n| ((1000 * received.min(n) + n / 2) / n) as u16);
        Self { active, thousandths }
    }

    fn publish(self, bus: &zbus::blocking::Connection) {
        let props = HashMap::from([
            ("count", Value::from(self.active)),
            ("count-visible", Value::from(self.active != 0)),
            ("progress", Value::from(f64::from(self.thousandths.unwrap_or(0)) / 1000.)),
            ("progress-visible", Value::from(self.thousandths.is_some())),
        ]);
        let _ = bus.emit_signal(None::<&str>, "/com/olodesktop/browser/downloads", "com.canonical.Unity.LauncherEntry", "Update", &("application://olo-browser.desktop", props));
    }
}

#[derive(Default)]
struct Pending {
    progress: Progress,
    done: VecDeque<Arc<Download>>,
}

struct Worker {
    pending: Arc<Mutex<Pending>>,
    signal: mpsc::SyncSender<()>,
}

impl Worker {
    fn post(&self, progress: Progress, done: Option<Arc<Download>>) {
        let mut pending = self.pending.lock().unwrap();
        if let Some(item) = done {
            if pending.done.len() == RECENT {
                pending.done.pop_front();
            }
            pending.done.push_back(item);
        } else if pending.progress == progress {
            return;
        }
        pending.progress = progress;
        let _ = self.signal.try_send(());
    }

    fn start() -> Option<Self> {
        let (signal, receiver) = mpsc::sync_channel(1);
        let pending = Arc::new(Mutex::new(Pending::default()));
        let queue = pending.clone();
        std::thread::Builder::new()
            .name("Browser saves".into())
            .spawn(move || {
                let bus = zbus::blocking::Connection::session().ok();
                let shown = Arc::new(Mutex::new(VecDeque::<(_, PathBuf)>::new()));
                let files = shown.clone();
                let notes = Notifier::with_events(tr("Browser"), "olo-browser", move |event| {
                    if let NoteEvent::Action { id, .. } = event {
                        let path = files.lock().unwrap().iter().find(|(key, _)| *key == id).map(|(_, path)| path.clone());
                        if let Some(file) = path {
                            let _ = olo_kit::tracker::open(&file);
                        }
                    }
                });
                let mut last = Progress::default();
                while receiver.recv().is_ok() {
                    let (progress, done) = {
                        let mut queue = queue.lock().unwrap();
                        (queue.progress, std::mem::take(&mut queue.done))
                    };
                    if let Some(connection) = &bus
                        && progress != last
                    {
                        progress.publish(connection);
                        last = progress;
                    }
                    for item in done {
                        let file = Path::new(&item.path);
                        let name = file_name(&item.path);
                        if item.status == 2 {
                            let note = Note::new(name).body(format!("{} · {}", tr("Download complete"), files::format_size(item.received))).action("reveal", tr("Show in Tracker"));
                            let mut saved = shown.lock().unwrap();
                            if saved.len() == RECENT {
                                saved.pop_front();
                            }
                            saved.push_back((notes.show(None, note), file.to_owned()));
                        } else {
                            notes.show(None, Note::new(tr("Download failed")).kind(NoteKind::Error).body(name));
                        }
                    }
                }
                if let Some(connection) = bus
                    && last.active > 0
                {
                    Progress::default().publish(&connection);
                }
            })
            .ok()?;
        Some(Self { pending, signal })
    }
}
