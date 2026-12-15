//! Mail's service: `olo-mail --service`, which the session keeps running
//! (no window). Every account is kept in step while Mail's window is
//! shut (each its `sync::Live`: the inbox the moment its server says,
//! IDLE; everything every ten minutes), so Deskbar's widget and the
//! window, when it opens, have what's new. New mail is told of as a
//! notification, a click opening it in Mail; a snoozed conversation
//! comes back at its time, marked unread on its server, and is told of
//! too. It holds `service.lock` in the store while it runs, its process
//! id written in it: Mail's window, which watches the store's folder,
//! sees it come (the file written) and go (the file closed, as its
//! process ends however it ends), and leaves keeping in step to it while
//! it's there (one IDLE an account, not two). Asleep otherwise: its
//! accounts' connections wait on their servers, and its own thread on
//! the next snooze's end, a snooze changed, or the accounts set up
//! changed (none due: no timer at all). Not in the demo (`main`).

use std::{
    collections::HashMap,
    fs::File,
    io::Write as _,
    sync::mpsc,
    time::{Duration, Instant},
};

use olo_kit::notify::{Note, NoteEvent, NoteKind, Notifier};
use olo_mail::{
    Account,
    book::Book,
    store::{Snooze, Store},
    sync::{Act, Job, Live, Told, Worker},
};

/// How long a snooze whose waking went wrong waits to be tried again.
const RETRY: Duration = Duration::from_secs(5 * 60);

/// Whether a service holds the store (another process's lock on
/// `service.lock`). Asked with the file opened to read only, and a shared
/// lock: opened to write, its closing was a write the store's watch heard,
/// which asked again: forty times a second, at rest, for as long as the
/// window was open (Astra's and Neon's reviews).
pub fn running(store: &Store) -> bool {
    let path = store.root().join("service.lock");
    let Ok(f) = std::fs::File::open(&path) else { return false };
    match f.try_lock_shared() {
        Ok(()) => {
            let _ = f.unlock();
            false
        }
        Err(std::fs::TryLockError::WouldBlock) => true,
        // (Can't be asked: taken as none, the window keeps in step itself.)
        Err(std::fs::TryLockError::Error(e)) => {
            tracing::info!("mail: whether the service runs couldn't be asked ({e})");
            false
        }
    }
}

enum Ev {
    /// An account's watch says how it's going: its id, and what the
    /// account reached when the watch began.
    Told(String, Option<String>, Told),
    Accounts,
    /// What's snoozed changed (the window snoozed one).
    Snoozes,
    /// A snooze woken: its conversation marked unread on its server (its
    /// newest message's key, its subject), to tell of; or not (why).
    Woke(Snooze, Result<String, String>),
    /// A notification's Show (its message's key).
    Show(String),
    /// Mail was quit (`resident::mail_off`): the service ends.
    Quit,
    /// The store folder was named by the watch (changed, replaced or a
    /// watch re-registration): recheck that the quit marker is still
    /// covered by a kernel watch, and re-arm or stop.
    Invalidated,
}

#[cfg(test)]
static STARTED_TX: olo_sync::Mutex<Option<mpsc::Sender<()>>> = olo_sync::Mutex::new(None);
#[cfg(test)]
static INVALIDATED_FOR_TESTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The accounts' files (`accounts`) and the store's snoozes watched, each
/// change told on `tx`: an account come or gone, or `snoozed.json`
/// written (a snooze the window made, or one let go of: the next wake
/// worked out again at once; it was only read at the last wake, so a
/// short snooze made since was missed for hours: Astra's and Neon's
/// reviews).
fn watch_changes(store: &Store, accounts: Vec<std::path::PathBuf>, tx: mpsc::Sender<Ev>) -> Option<olo_kit::watch::Watch> {
    let quit = crate::resident::quit_path(store.root());
    let mut followed = accounts.clone();
    followed.push(store.root().to_path_buf());
    // (Followed itself too, so its coming and going is heard even when
    // the store folder's watch overflows and only followed paths come.)
    followed.push(quit.clone());
    let watched = store.clone();
    olo_kit::watch::watch(followed, move |what| watch_paths(&watched, &accounts, &tx, what))
}

/// One call from the store's watch, `what` the paths it named. The quit
/// marker's folder coming or going (an overflow names only the followed
/// folders) looks at the marker again too.
fn watch_paths(store: &Store, accounts: &[std::path::PathBuf], tx: &mpsc::Sender<Ev>, what: &[std::path::PathBuf]) {
    let quit = crate::resident::quit_path(store.root());
    if what.iter().any(|p| accounts.contains(p)) {
        let _ = tx.send(Ev::Accounts);
    }
    if what.contains(&store.snoozed_path()) {
        let _ = tx.send(Ev::Snoozes);
    }
    let parent = what.iter().any(|p| p.as_path() == store.root());
    if what.contains(&quit) || (parent && crate::resident::was_quit(store.root()).unwrap_or(true)) {
        let _ = tx.send(Ev::Quit);
    }
    if parent {
        let _ = tx.send(Ev::Invalidated);
    }
}

/// The exit that tells the session the service isn't wanted
/// (`olo_xdg::SERVICE_NOT_WANTED`): it isn't started again.
fn not_wanted() -> std::process::ExitCode {
    std::process::ExitCode::from(olo_xdg::SERVICE_NOT_WANTED as u8)
}

/// The service, until the session ends it, or Mail is quit.
pub fn run() -> std::process::ExitCode {
    run_at_with(Store::open(), || {}, |store, tx| watch_changes(store, olo_mail::watched(), tx))
}

#[cfg(test)]
fn run_at(store: Store) -> std::process::ExitCode {
    run_at_with(store, || {}, |store, tx| watch_changes(store, Vec::new(), tx))
}

/// The service's start, with the place between its first check of the
/// quit marker and its watch that a test can hold (writing the marker
/// there must still be seen).
fn run_at_with(store: Store, between_check_and_watch: impl FnOnce(), mut arm_watch: impl FnMut(&Store, mpsc::Sender<Ev>) -> Option<olo_kit::watch::Watch>) -> std::process::ExitCode {
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
    // (This person's only: the folder 0700, the lock 0600.)
    let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(store.root());
    // Mail was quit: no mail until it is opened again. Said so, the
    // session doesn't start the service again, at this login or the next.
    match crate::resident::was_quit(store.root()) {
        Ok(true) => {
            tracing::info!("mail: Mail was quit; the service isn't wanted until Mail is opened again");
            return not_wanted();
        }
        Ok(false) => {}
        Err(e) => {
            tracing::warn!("mail: whether Mail was quit couldn't be told ({e}); the service stays stopped");
            return std::process::ExitCode::FAILURE;
        }
    }
    between_check_and_watch();
    let Ok(mut lock) = File::options().create(true).truncate(false).write(true).mode(0o600).open(store.root().join("service.lock")) else { return std::process::ExitCode::FAILURE };
    // (A window asking whether a service runs holds it for a moment: asked
    // again a few times before another service is taken to be running.)
    let mut held = lock.try_lock().is_ok();
    for _ in 0..10 {
        if held {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        held = lock.try_lock().is_ok();
    }
    if !held {
        tracing::info!("mail: another service keeps the mail in step");
        return std::process::ExitCode::SUCCESS;
    }
    // (Written: a window watching the store hears the service came.)
    let _ = lock.set_len(0).and_then(|()| writeln!(lock, "{}", std::process::id()));
    let (tx, rx) = mpsc::channel::<Ev>();
    let shown = tx.clone();
    let notes = Notifier::with_events("Mail", "olo-mail", move |e| {
        if let NoteEvent::Action { key, .. } = e
            && let Some(letter) = key.strip_prefix("show:")
        {
            let _ = shown.send(Ev::Show(letter.to_owned()));
        }
    });
    // (The watch is armed before accounts are opened, and the marker
    // looked at again after it is armed: a Quit written between the first
    // look and the watch is caught here, and one written after is heard.)
    let Some(mut watch) = arm_watch(&store, tx.clone()) else {
        tracing::warn!("mail: the store couldn't be watched; the service can't see Mail quit, so it doesn't run");
        return std::process::ExitCode::FAILURE;
    };
    if !watch.covers(&crate::resident::quit_path(store.root())) {
        tracing::warn!("mail: the quit marker's folder couldn't be watched; the service can't see Mail quit, so it doesn't run");
        return std::process::ExitCode::FAILURE;
    }
    match crate::resident::was_quit(store.root()) {
        Ok(true) => {
            tracing::info!("mail: Mail was quit; the service isn't wanted until Mail is opened again");
            return not_wanted();
        }
        Ok(false) => {}
        Err(e) => {
            tracing::warn!("mail: whether Mail was quit couldn't be told ({e}); the service stays stopped");
            return std::process::ExitCode::FAILURE;
        }
    }
    #[cfg(test)]
    if let Some(tx) = STARTED_TX.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.send(());
    }
    let mut lives: HashMap<String, Live> = HashMap::new();
    let mut workers: HashMap<String, Worker> = HashMap::new();
    // (What each was started for: an account changed to another server
    // gets new ones, the old let go of.)
    let mut reaches: HashMap<String, Option<String>> = HashMap::new();
    let mut accounts: Vec<Account> = Vec::new();
    // Snoozes being woken (not again till they're answered), and those
    // whose waking went wrong (tried again after a while).
    let mut waking: Vec<Snooze> = Vec::new();
    let mut later: Vec<(Snooze, Instant)> = Vec::new();
    let mut fresh = true;
    loop {
        if fresh {
            fresh = false;
            accounts = olo_mail::accounts();
            let now: HashMap<String, Option<String>> = accounts.iter().map(|a| (a.id(), olo_mail::servers::reach(a))).collect();
            let same = |a: &String| now.get(a).is_some_and(|r| reaches.get(a) == Some(r));
            lives.retain(|a, _| same(a));
            workers.retain(|a, _| same(a));
            reaches = now;
            for a in &accounts {
                let id = a.id();
                if !lives.contains_key(&id) {
                    let (send, told, reach) = (tx.clone(), id.clone(), reaches.get(&id).cloned().flatten());
                    lives.insert(
                        id.clone(),
                        Live::start(a.clone(), store.clone(), reach.clone(), {
                            let reach = reach.clone();
                            move |t| {
                                let _ = send.send(Ev::Told(told.clone(), reach.clone(), t));
                            }
                        }),
                    );
                    workers.insert(id, Worker::start(a.clone(), store.clone(), reach));
                }
            }
        }
        // What's due woken now (overdue at the start too: one that ended
        // while the computer slept isn't waited on for hours). Due and the
        // next one's time from one reading at one time: two, and one that
        // ended between them was neither, and waited for anything else to
        // come: Astra's review.
        later.retain(|(_, at)| *at > Instant::now());
        let now = crate::now();
        let snoozed = store.snoozed();
        let due: Vec<Snooze> = snoozed.iter().filter(|s| s.until <= now && !waking.contains(s) && !later.iter().any(|(l, _)| l == *s)).cloned().collect();
        if !due.is_empty() {
            waking.extend(wake(&store, &accounts, &workers, due, &tx));
        }
        // Asleep until something comes, or the next snooze ends (none:
        // no timer at all).
        let next = snoozed.iter().filter(|s| !waking.contains(s)).map(|s| s.until).filter(|u| *u > now).min();
        let retry = later.iter().map(|(_, at)| *at).min();
        let wait = [next.map(|u| Duration::from_secs((u - now).max(1) as u64)), retry.map(|at| at.saturating_duration_since(Instant::now()).max(Duration::from_secs(1)))].into_iter().flatten().min();
        let ev = match wait {
            Some(w) => match rx.recv_timeout(w) {
                Ok(ev) => Some(ev),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(ev) => Some(ev),
                Err(_) => break,
            },
        };
        match ev {
            // (From where an account was before it was moved: let go of.)
            Some(Ev::Told(id, reach, _)) if reaches.get(&id) != Some(&reach) => {}
            Some(Ev::Told(id, reach, Told::Synced(synced))) => {
                for note in arrivals(&id, reach.as_deref(), &synced.new) {
                    notes.show(None, note);
                }
            }
            Some(Ev::Told(id, _, Told::Failed(e))) => tracing::info!("mail: {id}: {e}"),
            Some(Ev::Told(..)) | Some(Ev::Snoozes) | None => {}
            Some(Ev::Accounts) => fresh = true,
            Some(Ev::Quit) => match crate::resident::was_quit(store.root()) {
                Ok(true) => {
                    tracing::info!("mail: Mail was quit; the service ends until Mail is opened again");
                    return not_wanted();
                }
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!("mail: whether Mail was quit couldn't be told ({e}); the service ends");
                    return std::process::ExitCode::FAILURE;
                }
            },
            Some(Ev::Invalidated) => {
                #[cfg(test)]
                INVALIDATED_FOR_TESTS.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                let quit = crate::resident::quit_path(store.root());
                if !watch.covers(&quit) {
                    drop(watch);
                    let Some(next) = arm_watch(&store, tx.clone()) else {
                        tracing::warn!("mail: the store's watch couldn't be re-armed; Mail quit couldn't be seen, so the service doesn't run");
                        return std::process::ExitCode::FAILURE;
                    };
                    if !next.covers(&quit) {
                        tracing::warn!("mail: the quit marker's folder couldn't be watched after the store changed; the service can't see Mail quit, so it doesn't run");
                        return std::process::ExitCode::FAILURE;
                    }
                    watch = next;
                }
                match crate::resident::was_quit(store.root()) {
                    Ok(true) => {
                        tracing::info!("mail: Mail was quit; the service ends until Mail is opened again");
                        return not_wanted();
                    }
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!("mail: whether Mail was quit couldn't be told ({e}); the service ends");
                        return std::process::ExitCode::FAILURE;
                    }
                }
            }
            Some(Ev::Woke(s, result)) => {
                waking.retain(|w| *w != s);
                match result {
                    Ok(_) if !olo_mail::servers::still_reaches(&s.account, s.reach.as_deref()) => {}
                    Ok(key) if !key.is_empty() => {
                        let note = reminder(&s, key);
                        notes.show(None, note);
                    }
                    // (Its conversation not kept here (older than what's
                    // kept): told of by the subject it was snoozed with.)
                    Ok(_) if !s.subject.is_empty() => {
                        notes.show(None, Note::new(olo_kit::words::tr("Back from snooze")).body(s.subject.clone()).icon("mail").kind(NoteKind::Important));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::info!("mail: a snooze couldn't be woken ({e}): tried again later");
                        later.push((s, Instant::now() + RETRY));
                    }
                }
            }
            Some(Ev::Show(key)) => show(&key),
        }
    }
    std::process::ExitCode::SUCCESS
}

/// A notification and a widget can both outlive the account. Only the
/// message key and the random revision travel in an IMAP launch argument.
pub(super) fn target(id: &str, reach: Option<&str>, key: &str) -> Option<String> {
    if id.starts_with("imap:") {
        let revision = olo_mail::servers::revision_of(reach?)?;
        Some(format!("{key}:{revision}"))
    } else {
        Some(key.to_owned())
    }
}

fn with_show(note: Note, id: &str, reach: Option<&str>, key: &str) -> Note {
    let Some(target) = target(id, reach, key) else { return note };
    note.action(format!("show:{target}"), olo_kit::words::tr("Show")).shows(["--show".to_owned(), target])
}

/// A sync can finish after Preferences saves a different server. Check
/// once per batch, off the window thread, before publishing any subjects.
pub(super) fn arrivals(id: &str, reach: Option<&str>, new: &[(String, olo_mail::Summary)]) -> Vec<Note> {
    if new.is_empty() || !olo_mail::servers::still_reaches(id, reach) {
        return Vec::new();
    }
    new.iter().take(5).map(|(key, m)| arrival(id, reach, key, m)).collect()
}

pub(super) fn arrival(id: &str, reach: Option<&str>, key: &str, m: &olo_mail::Summary) -> Note {
    let note = Note::new(m.from.shown()).body(if m.snippet.is_empty() { m.subject.clone() } else { format!("{}\n{}", m.subject, m.snippet) }).icon("mail").kind(NoteKind::Important);
    with_show(note, id, reach, key)
}

pub(super) fn reminder(s: &Snooze, key: String) -> Note {
    let note = Note::new(olo_kit::words::tr("Back from snooze")).body(s.subject.clone()).icon("mail").kind(NoteKind::Important);
    with_show(note, &s.account, s.reach.as_deref(), &key)
}

/// Mail opened on a message (a notification's Show).
fn show(key: &str) {
    let Ok(exe) = std::env::current_exe() else { return };
    let exe = std::path::PathBuf::from(exe.to_string_lossy().trim_end_matches(" (deleted)"));
    let _ = std::process::Command::new(exe).args(["--show", key]).stdin(std::process::Stdio::null()).spawn().map(olo_xdg::reap_child);
}

/// The snoozes `due` woken: each conversation's newest message marked
/// unread on its server, the snooze let go of once that's done (gone
/// wrong, it stays, tried again later: let go of first, a failed waking
/// lost the reminder), and told of (`Ev::Woke`). One whose conversation
/// a reply woke already, or that isn't kept any more, is let go of with
/// nothing marked (a reply read since isn't marked unread again). Those
/// being woken.
fn wake(store: &Store, accounts: &[Account], workers: &HashMap<String, Worker>, due: Vec<Snooze>, tx: &mpsc::Sender<Ev>) -> Vec<Snooze> {
    let now = crate::now();
    let book = Book::new(store.load(accounts), &[], now);
    let mut waking = Vec::new();
    for s in due {
        // (Its removal's own answer: let go of with an error dropped, it
        // was told of as done, still due, told of again, for ever: Astra's
        // review.)
        let let_go = |s: &Snooze| store.change_snoozed(|all| all.retain(|x| x != s)).map(|_| ()).map_err(|e| e.to_string());
        // (Each told of counted as being woken from the moment it's told:
        // an answer waiting behind other events, it was woken again, and
        // again: Neon's review.)
        let mut tell = |s: Snooze, r: Result<String, String>| {
            waking.push(s.clone());
            let _ = tx.send(Ev::Woke(s, r));
        };
        // (Its account not here now (not yet read, signed out): kept, tried
        // again later; let go of, the reminder was lost: Astra's review.)
        if !accounts.iter().any(|a| a.is(&s.account)) {
            tell(s, Err("its account isn't set up now".into()));
            continue;
        }
        // (Its account's mail not read here yet (the service just started,
        // nothing kept): kept, tried again later; taken for a conversation
        // gone, it was let go of and never marked unread: Neon's review.)
        if !book.accounts.iter().any(|m| m.account.is(&s.account) && !m.folders.is_empty()) {
            tell(s, Err("its mail isn't read here yet".into()));
            continue;
        }
        let Some(t) = book.threads.iter().find(|t| book.accounts[t.account].account.is(&s.account) && t.letters.iter().any(|&l| s.ids.contains(&book.letters[l].s.id))) else {
            // (Not kept any more: told of all the same, by its subject.)
            let r = let_go(&s).map(|()| String::new());
            tell(s, r);
            continue;
        };
        // (Snoozed in a version of the account saved over since: its
        // messages there are another's; let go of, told of by its subject.)
        if book.accounts[t.account].reach != s.reach {
            let r = let_go(&s).map(|()| String::new());
            tell(s, r);
            continue;
        }
        if t.latest > s.at {
            if let Err(e) = let_go(&s) {
                tell(s, Err(e));
            }
            continue;
        }
        let a = &book.accounts[t.account];
        let newest = book.newest(t);
        let (Some(w), Some((c, f))) = (workers.get(&a.account.id()), newest.copies.iter().find(|c| c.uid > 0).and_then(|c| Some((c, a.folders.get(c.folder)?)))) else {
            tell(s, Err("its account isn't connected".into()));
            continue;
        };
        let (send, store, snooze, key) = (tx.clone(), store.clone(), s.clone(), newest.key.clone());
        w.ask(Job::Act {
            act: Act::Flag { folder: f.name.clone(), validity: f.validity, uids: vec![c.uid], flag: "\\Seen".into(), on: false },
            reply: Box::new(move |r| {
                let r = r.and_then(|_| store.change_snoozed(|all| all.retain(|x| *x != snooze)).map(|_| key).map_err(|e| e.to_string()));
                let _ = send.send(Ev::Woke(snooze, r));
            }),
        });
        waking.push(s);
    }
    waking
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ends a test whose event never came; never a measure of time.
    const HANG_GUARD: Duration = Duration::from_secs(75);

    /// A snooze due as the service starts, its account's mail not read
    /// here yet: kept, told of as not woken (tried again later), counted as
    /// being woken meanwhile; taken for a conversation gone, it was let go
    /// of and never marked unread (Neon's review).
    #[test]
    fn a_snooze_waits_for_its_mail_to_be_read() {
        let dir = crate::test_dir::new("mail-wake-");
        let store = Store::at(dir.path());
        let account = olo_mail::Account { provider: olo_mail::Provider::Fastmail, address: "ada@example.org".into() };
        let s = Snooze { account: account.id(), ids: vec!["x@y".into()], until: 1, at: 0, subject: "Invoice".into(), reach: None };
        store.save_snoozed(std::slice::from_ref(&s)).unwrap();
        let (tx, rx) = mpsc::channel();
        let waking = wake(&store, std::slice::from_ref(&account), &HashMap::new(), vec![s.clone()], &tx);
        assert_eq!(waking, std::slice::from_ref(&s), "counted as being woken");
        assert!(matches!(rx.try_recv(), Ok(Ev::Woke(w, Err(_))) if w == s), "told of as not woken yet");
        assert_eq!(store.snoozed(), [s], "kept, for later");
    }

    /// A write to service.lock wakes the window, which asks again. Checking
    /// whether Mail runs must leave the store quiet even when the lock is free.
    #[test]
    fn asking_whether_a_service_runs_is_quiet() {
        let dir = crate::test_dir::new("mail-quiet-");
        let store = Store::at(dir.path());
        let path = store.root().join("service.lock");
        let lock = File::options().create(true).truncate(false).write(true).open(&path).unwrap();
        lock.lock().unwrap();
        let (tx, rx) = mpsc::channel();
        let _watch = olo_kit::watch::watch([store.root().to_owned()], move |paths| {
            let _ = tx.send(paths.to_vec());
        })
        .expect("watched");
        let next = || rx.recv_timeout(Duration::from_secs(10)).expect("store watch stalled");
        let check = |held, marker: &str| {
            assert_eq!(running(&store), held);
            // The watch delivers a close for writing before the marker or in
            // the same batch. Creating a directory sends one event.
            let marker = dir.path().join(marker);
            std::fs::create_dir(&marker).unwrap();
            assert_eq!(next(), [store.root().to_owned(), marker], "checking the service woke the store watch");
        };
        check(true, "held");
        drop(lock);
        assert!(next().contains(&path), "the watch missed the service closing its lock");
        check(false, "free");
    }

    /// Mail quit, the mail stops coming: the running service is told
    /// through the store's folder, and started again (the next login) it
    /// ends at once saying it isn't wanted, so the session leaves it
    /// stopped until Mail is opened again.
    #[test]
    fn quitting_mail_stops_the_service_until_mail_opens() {
        let dir = crate::test_dir::new("mail-quit-");
        let store = Store::at(dir.path());
        std::fs::create_dir_all(store.root()).unwrap();
        let (tx, rx) = mpsc::channel();
        let _watch = watch_changes(&store, Vec::new(), tx).expect("watched");
        crate::resident::mail_off(store.root()).expect("the quit marker could not be written");
        let deadline = Instant::now() + HANG_GUARD;
        let mut heard = false;
        while !heard && Instant::now() < deadline {
            heard = matches!(rx.recv_timeout(deadline.saturating_duration_since(Instant::now())), Ok(Ev::Quit));
        }
        assert!(heard, "Mail quit, and the running service not told");
        assert_eq!(run_at(store.clone()), not_wanted(), "started at the next login, it ran");
    }

    /// A snooze made (written by the window) wakes the service at once,
    /// to work out its next wake again: one made after it last looked was
    /// waited past.
    #[test]
    fn a_snooze_made_wakes_the_service() {
        let dir = crate::test_dir::new("mail-service-");
        let store = Store::at(dir.path());
        std::fs::create_dir_all(store.root()).unwrap();
        let (tx, rx) = mpsc::channel();
        let _watch = watch_changes(&store, Vec::new(), tx).expect("watched");
        store.change_snoozed(|all| all.push(Snooze { account: "gmail:ada@example.com".into(), ids: vec!["a@x".into()], until: crate::now() + 60, ..Snooze::default() })).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut heard = false;
        while !heard && Instant::now() < deadline {
            heard = matches!(rx.recv_timeout(deadline.saturating_duration_since(Instant::now())), Ok(Ev::Snoozes));
        }
        assert!(heard, "snoozed.json written, and the service not told");
    }

    /// A Quit written between the service's first look at the marker and
    /// its watch being armed is still seen before any account is opened,
    /// and ends the service as not wanted.
    #[test]
    fn quit_between_the_first_check_and_the_watch_is_not_missed() {
        let dir = crate::test_dir::new("mail-quit-race-");
        let store = Store::at(dir.path());
        let path = store.root().to_path_buf();
        let (reached_tx, reached) = mpsc::channel();
        let (go_tx, go) = mpsc::channel();
        let (ended_tx, ended) = mpsc::channel();
        let worker = store.clone();
        let started = std::thread::spawn(move || {
            let code = run_at_with(
                worker,
                move || {
                    reached_tx.send(()).unwrap();
                    go.recv_timeout(HANG_GUARD).expect("the test never let the service go on");
                },
                |store, tx| watch_changes(store, Vec::new(), tx),
            );
            let _ = ended_tx.send(code);
        });
        reached.recv_timeout(HANG_GUARD).expect("the service never reached its startup window");
        crate::resident::mail_off(&path).expect("the quit marker could not be written");
        go_tx.send(()).unwrap();
        let code = ended.recv_timeout(HANG_GUARD).expect("the service missed a Quit written before its watch was armed");
        assert_eq!(code, not_wanted(), "the service kept running after a Quit written before its watch was armed");
        started.join().unwrap();
    }

    /// A watch that cannot be armed stops the service explicitly instead
    /// of running on unable to see Mail quit.
    #[test]
    fn a_service_without_a_watch_refuses_to_run() {
        let dir = crate::test_dir::new("mail-watch-failed-");
        let store = Store::at(dir.path());
        let code = run_at_with(store, || {}, |_, _| None);
        assert_eq!(code, std::process::ExitCode::FAILURE, "the service ran without a watch");
    }

    /// `watch::watch` returns Some even when the kernel refuses a watch
    /// descriptor: a store folder that cannot be read cannot be watched,
    /// so coverage of the quit marker is false and the service refuses to
    /// run instead of syncing blind.
    #[test]
    fn a_watch_that_cannot_cover_the_quit_marker_stops_the_service() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = crate::test_dir::new("mail-watch-uncovered-");
        let store = Store::at(dir.path().join("store"));
        std::fs::create_dir_all(store.root()).unwrap();
        // Readable names are needed to watch it; write and search let the
        // service lock file be made, and its marker checked.
        std::fs::set_permissions(store.root(), std::fs::Permissions::from_mode(0o311)).unwrap();
        let root = store.root().to_path_buf();
        let (result_tx, result_rx) = mpsc::channel();
        let ended = std::thread::spawn(move || {
            let code = run_at_with(store, || {}, |store, tx| watch_changes(store, Vec::new(), tx));
            let _ = result_tx.send(code);
        });
        let code = result_rx.recv_timeout(HANG_GUARD).expect("the service didn't stop when its watch couldn't cover the quit marker");
        ended.join().unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(code, std::process::ExitCode::FAILURE, "the service ran though its quit marker couldn't be watched");
    }

    /// The service starts cleanly with no quit marker yet; then the store
    /// directory is replaced by an already unreadable-but-writable one.
    /// The parent invalidation makes the service recheck watch coverage,
    /// and it stops instead of running on unable to hear a later Quit.
    #[test]
    fn a_replaced_store_that_loses_watch_coverage_stops_the_service() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = crate::test_dir::new("mail-watch-replaced-");
        let store = Store::at(dir.path().join("store"));
        std::fs::create_dir_all(store.root()).unwrap();
        let root = store.root().to_path_buf();
        let old = dir.path().join("store-old");
        let replacement = dir.path().join("store-new");
        let (started_tx, started_rx) = mpsc::channel();
        *STARTED_TX.lock().unwrap_or_else(|e| e.into_inner()) = Some(started_tx);
        INVALIDATED_FOR_TESTS.store(0, std::sync::atomic::Ordering::Release);
        let (result_tx, result_rx) = mpsc::channel();
        let ended = std::thread::spawn(move || {
            let code = run_at_with(store, || {}, |store, tx| watch_changes(store, Vec::new(), tx));
            let _ = result_tx.send(code);
        });
        started_rx.recv_timeout(HANG_GUARD).expect("the service didn't pass its initial watch coverage check");
        // (Made with its final permissions before it is moved into place,
        // so a watch descriptor on the old inode can't keep it alive.)
        std::fs::create_dir(&replacement).unwrap();
        std::fs::set_permissions(&replacement, std::fs::Permissions::from_mode(0o311)).unwrap();
        std::fs::rename(&root, &old).unwrap();
        std::fs::rename(&replacement, &root).unwrap();
        let code = result_rx.recv_timeout(HANG_GUARD).expect("the service kept running after its store's watch coverage was lost");
        ended.join().unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o700)).unwrap();
        *STARTED_TX.lock().unwrap_or_else(|e| e.into_inner()) = None;
        assert!(INVALIDATED_FOR_TESTS.load(std::sync::atomic::Ordering::Acquire) > 0, "the invalidation branch never ran");
        assert_eq!(code, std::process::ExitCode::FAILURE, "the service ran on after its quit marker's folder couldn't be watched");
    }

    /// An overflow reports only the followed folders (the store folder);
    /// a watcher call naming only that folder still checks the marker.
    #[test]
    fn a_parent_only_overflow_event_finds_the_quit_marker() {
        let dir = crate::test_dir::new("mail-overflow-");
        let store = Store::at(dir.path());
        std::fs::create_dir_all(store.root()).unwrap();
        crate::resident::mail_off(store.root()).unwrap();
        let (tx, rx) = mpsc::channel();
        watch_paths(&store, &[], &tx, &[store.root().to_path_buf()]);
        assert!(matches!(rx.recv_timeout(HANG_GUARD), Ok(Ev::Quit)), "a parent-only overflow event missed the quit marker");
    }
}
