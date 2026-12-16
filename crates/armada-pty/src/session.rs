//! Managed PTY sessions combining Linux PTYs, in-process `GhosttyTerminal`
//! (`olo-rex-vt`), strictly ordered input writing, live output subscribers,
//! `/proc` resource telemetry, and hot-upgrade handoff.

use std::collections::HashMap;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak, mpsc};
use std::time::{Duration, Instant};

use olo_armada_proto::{PTY_COPY_KEPT, PTY_COPY_MOST, PtyKey, ResourceStats, new_id};
use olo_rex_vt::{Copied, FormatKind, GhosttyTerminal, KeyEncoder, KeyMods, KeyPress};
use olo_sync::{Condvar, Mutex};

#[path = "preview.rs"]
pub mod preview;

use crate::job::{JobHandoff, JobTerm};
use crate::proc_stats::{ProcSnapshot, ProcTable};
use crate::pty::{Checked, HandoffEntry, LaunchFailure, PtyError, PtySpawnConfig, SpawnedPty};

/// Output/lifecycle events pushed by a [`PtySession`] to subscribed listeners.
#[derive(Clone, Debug)]
pub enum PtyEvent {
    /// What its program wrote, as read, and the number of this change of its screen
    /// (`seq`: [`PtySession::snapshot`]).
    Output { pty_id: String, tree_id: String, handle: String, seq: u64, bytes: Vec<u8> },
    /// Its screen made `cols` × `rows` (change number `seq`), before its program was told.
    Resized { pty_id: String, tree_id: String, handle: String, seq: u64, cols: u16, rows: u16 },
    Exited { pty_id: String, tree_id: String, handle: String, code: i32 },
    /// Its program copied something (OSC 52): kept in the terminal's one slot, the newest
    /// only, for a person's app to take by `id` ([`PtySession::copied`]); its size; whether
    /// it was too long to keep ([`PTY_COPY_MOST`]: the slot as it was); who last typed here
    /// (the writer id of a person's app run). Never its text: that is the slot's alone.
    /// `slot`, for whoever passes it on to let it go after [`PTY_COPY_KEPT`].
    Copied { pty_id: String, tree_id: String, handle: String, id: u64, bytes: u64, too_long: bool, typist: Option<String>, slot: CopySlot },
}

/// `key` by `encoder`, as it was set: none where it makes nothing of it.
fn encode(encoder: &mut KeyEncoder, key: &PtyKey) -> Option<Vec<u8>> {
    let mods = KeyMods(if key.shift { KeyMods::SHIFT } else { 0 } | if key.ctrl { KeyMods::CTRL } else { 0 } | if key.alt { KeyMods::ALT } else { 0 });
    encoder.encode(KeyPress { name: &key.key, mods, text: &key.text, repeat: key.repeat }).ok().flatten().filter(|said| !said.is_empty())
}

/// What Enter, Tab, Backspace and Escape with modifiers send in Olo's terminals where the
/// program pushed no kitty flags (the kit's `term_keys`, xterm's defaults): as without
/// Ctrl or Shift (Shift+Tab xterm's back-tab), Alt an Escape before. libghostty's encoder
/// puts these as xterm's modifyOtherKeys sequences (`CSI 27;5;13~`), which a program that
/// asked for nothing may not read (a shell prints them): `oa key ctrl-enter` sends what a
/// person's Ctrl+Enter does. None for any other key.
fn xterm_key(key: &PtyKey) -> Option<Vec<u8>> {
    let byte = match key.key.as_str() {
        "enter" => b'\r',
        "tab" if key.shift => return Some(b"\x1b[Z".to_vec()),
        "tab" => b'\t',
        "backspace" if key.ctrl => 0x08,
        "backspace" => 0x7f,
        "escape" => 0x1b,
        _ => return None,
    };
    Some(if key.alt { vec![0x1b, byte] } else { vec![byte] })
}

/// What a program copied in a terminal, kept for a person's app to take.
struct Kept {
    id: u64,
    text: Vec<u8>,
    at: Instant,
}

/// A terminal's slot for what its program last copied, as its [`PtyEvent::Copied`] holds
/// it: gone with the terminal.
#[derive(Clone)]
pub struct CopySlot(Weak<Mutex<Option<Kept>>>);

impl CopySlot {
    /// Copy `id` let go, where it is still the one kept (it was kept [`PTY_COPY_KEPT`]).
    pub fn expire(&self, id: u64) {
        if let Some(slot) = self.0.upgrade() {
            let mut kept = slot.lock().unwrap_or_else(|e| e.into_inner());
            if kept.as_ref().is_some_and(|c| c.id == id) {
                *kept = None;
            }
        }
    }
}

impl std::fmt::Debug for CopySlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CopySlot")
    }
}

/// A look at a session's screen just before the Return of what the daemon typed
/// ([`PtySession::write_message_and_submit_looking`]): its text and its text without what is
/// drawn faint, as [`PtySession::screen_since_typed`] reads them, and whether it was drawn
/// since the words were written.
pub type ScreenLook<'a> = &'a dyn Fn(&str, &str, bool);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputScreenStamp {
    seq: u64,
    pub human_input: u64,
}

pub struct InputScreen {
    pub text: String,
    pub cols: u16,
    pub cursor: Option<(u16, u16)>,
    pub stamp: InputScreenStamp,
}

/// Where a screen-checked prompt stopped.
pub enum PromptWrite {
    Submitted,
    Blocked,
    Drafted,
}

/// An approval card and the single write it can still authorize.
#[derive(Debug)]
pub struct AnswerClaim {
    pub id: String,
    taken: AtomicBool,
}

impl AnswerClaim {
    pub fn new(id: String) -> Arc<Self> {
        Arc::new(Self { id, taken: AtomicBool::new(false) })
    }

    /// The writer takes the answer or an explicit choice cancels it.
    pub fn take(&self) -> bool {
        !self.taken.swap(true, Ordering::AcqRel)
    }
}

enum InputCheck {
    Stamp(InputScreenStamp),
    Answer(InputScreenStamp, Arc<AnswerClaim>),
    Screen(ScreenAllowsInput, u64),
}

pub type ScreenAllowsInput = fn(&str, &str) -> bool;

/// What the thread that writes a terminal's input is sent.
enum Input {
    Bytes(Vec<u8>),
    Checked {
        bytes: Vec<u8>,
        check: InputCheck,
        before: Instant,
        written: mpsc::Sender<bool>,
        #[cfg(feature = "test-snapshot")]
        on_dequeue: Option<Box<dyn FnOnce() + Send>>,
    },
    /// Told once everything sent before it has been written.
    Written(mpsc::Sender<()>),
    /// What the daemon typed ([`PtySession::write_message_and_submit`]) so far has all
    /// been written: the screen's count now is its mark ([`PtySession::screen_since_typed`]).
    /// Sent once its words are queued, and again just before its Return.
    TypedWritten,
}

/// A terminal's screen and history as a `GHOSTSNP` snapshot ([`PtySession::snapshot`]):
/// its size, and the number of the last change of the screen it holds (`seq`): every change
/// after it is told with a higher one ([`PtyEvent::Output`], [`PtyEvent::Resized`]).
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub bytes: Vec<u8>,
    pub cols: u16,
    pub rows: u16,
    pub seq: u64,
}

/// How long [`PtySession::snapshot`] waits for a program in the middle of writing a sequence
/// to finish it (half a colour, half a character: libghostty encodes no screen then).
pub const SNAPSHOT_WAIT: Duration = Duration::from_secs(1);

#[cfg(feature = "test-snapshot")]
thread_local! {
    pub static ON_ANSWER_DEQUEUE: std::cell::Cell<Option<Box<dyn FnOnce() + Send>>> = const { std::cell::Cell::new(None) };
    /// The engine test releases the rest of a split write once its attach is waiting.
    /// Only that thread's next wait uses the test's hang guard.
    pub static ON_SNAPSHOT_WAIT: std::cell::Cell<Option<Box<dyn FnOnce() -> Duration>>> = const { std::cell::Cell::new(None) };
}

/// A hand-over's bounds, for all the daemon's terminals at once, however many: what was
/// typed written, then a screen in the middle of a sequence read on to its end
/// ([`PtyManager::prepare_all_handoffs`]).
const HANDOFF_WRITTEN: Duration = Duration::from_millis(500);
const HANDOFF_READ_ON: Duration = Duration::from_millis(500);

/// Cancel (CAN): ends any sequence a screen is in the middle of, drawing nothing; half a
/// character before it is drawn as one replacement character.
const CANCEL: &[u8] = b"\x18";

/// Where a terminal's reader stands with a hand-over to the daemon's next build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hand {
    Reading,
    /// Nothing more is typed, and it reads on only until its screen is between sequences.
    ReadOn,
    /// It reads nothing: what the program writes waits in the kernel for the next build.
    Held,
}

/// One live PTY session with its own `GhosttyTerminal` and strictly ordered writer.
pub struct PtySession {
    pub pty_id: String,
    /// The run of its agent's sockets it was started with (`PtySpawnConfig::run`).
    pub run: u64,
    /// A person's terminal, as it was started (`PtySpawnConfig::personal`).
    pub personal: bool,
    pub tree_id: String,
    pub handle: String,
    pub pid: u32,
    pty: Arc<SpawnedPty>,
    term: Arc<Mutex<preview::Screen>>,
    /// Dedicated channel guaranteeing strictly in-order writes into the PTY master.
    input_tx: mpsc::Sender<Input>,
    alive: Arc<AtomicBool>,
    lifetime: Lifetime,
    exit_code: Arc<Mutex<Option<i32>>>,
    /// The signal that ended its program (its init's, through its init), 0 where none did:
    /// set before `exit_code`.
    exit_signal: Arc<std::sync::atomic::AtomicI32>,
    /// Told as its exit code is set ([`Self::wait_exit`]).
    exited: Arc<Condvar>,
    /// A job's terminal's own (`crate::job`): none for an agent's or a person's terminal.
    pub job: Option<Arc<JobTerm>>,
    last_proc: Mutex<Option<(u64, Instant)>>,
    subscribers: Arc<Mutex<Vec<mpsc::Sender<PtyEvent>>>>,
    /// Where a hand-over to the build that takes over stands: while it is under way nothing
    /// is typed, and the reader reads nothing (or, its screen in the middle of a sequence,
    /// on to that sequence's end): what the program writes waits in the kernel for that build.
    /// Its reader waits for its program's end, and says it ended, under its lock; and its
    /// end is claimed to be told under it ([`Self::claim_end`]).
    handing_over: Arc<(Mutex<Hand>, Condvar)>,
    /// Its program's end claimed by this build to tell ([`Self::claim_end`]): an end not
    /// claimed is handed to the next build with the terminal ([`Self::hold_for_handoff`]).
    end_claimed: AtomicBool,
    /// The number of the last change of its screen: what its program wrote, a resize.
    /// Changed only under the screen's lock, where each change is made and passed on, so
    /// the numbers' order is the screen's and every listener's.
    seq: Arc<AtomicU64>,
    human_input: Arc<AtomicU64>,
    /// Snapshots asked while the screen was in the middle of a sequence: taken by the
    /// reader at the end of the first write that leaves it between sequences (`wishing`:
    /// whether any is asked).
    wishes: Arc<Mutex<Vec<mpsc::Sender<Snapshot>>>>,
    wishing: Arc<AtomicBool>,
    /// Held while one message is typed and entered, so two sent at once aren't mixed
    /// (one's text, the other's, then two Enters).
    typing: Mutex<()>,
    /// The last numbered write taken from each client that numbers them, the latest last.
    input_seen: Mutex<Vec<(String, u64)>>,
    /// Who last typed here (the writer id of a person's app run), whose desktop this
    /// terminal's SSH keys are asked of; none since anything else wrote here (an agent, the
    /// daemon), or since the terminal was handed to another build of the daemon. With it, its
    /// turn: counted up at each change of who it is, so what one asked in an earlier turn
    /// (theirs, someone else's between, theirs again) is never taken for this one's.
    typist: Arc<Mutex<(Option<String>, u64)>>,
    /// What its program last copied (OSC 52), for a person's app to take: the newest only,
    /// for [`PTY_COPY_KEPT`], none once the program has ended.
    copy: Arc<Mutex<Option<Kept>>>,
    /// The size last set: columns, rows, and a cell's width and height in pixels.
    size: Mutex<(u16, u16, u16, u16)>,
    /// How long its program ran, from its start to its end, once it has ended: none for one
    /// adopted from the build before (whose start this one didn't see), or still running.
    /// (Measured where it ends, not where it is looked at: a busy look 6 s on took a shell
    /// that failed in 1 for one that had run.)
    lived: Arc<Mutex<Option<Duration>>>,
    /// How many of its program's writes are on its screen: counted as each is put there,
    /// under the screen's lock.
    drawn: Arc<AtomicU64>,
    /// [`Self::drawn`] when what the daemon last typed had been written to its program: its
    /// words, then its Return ([`Self::write_message_and_submit_looking`]); `u64::MAX` till
    /// its words have been.
    typed_drawn: Arc<AtomicU64>,
}

impl PtySession {
    /// Spawn a new PTY session and start its reader + ordered writer threads.
    pub fn spawn(tree_id: String, handle: String, cfg: &PtySpawnConfig, on_event: Option<mpsc::Sender<PtyEvent>>) -> Result<Arc<Self>, PtyError> {
        let pty = Arc::new(SpawnedPty::spawn(cfg)?);
        Self::from_spawned(new_id(), cfg.run, cfg.personal, tree_id, handle, pty, cfg.cols, cfg.rows, (None, 0), on_event, None, cfg.job.clone(), Lifetime::default())
    }

    /// Adopt an inherited PTY across a `SIGURG` hot-upgrade.
    ///
    /// # Safety
    /// `entry.master_fd` must be a valid inherited PTY master descriptor.
    pub unsafe fn adopt(entry: &HandoffEntry, on_event: Option<mpsc::Sender<PtyEvent>>, job: Option<Arc<JobTerm>>) -> Result<Arc<Self>, PtyError> {
        let pty = Arc::new(unsafe { SpawnedPty::adopt(entry.master_fd, entry.pid as libc::pid_t, (entry.started_ns > 0).then_some(entry.started_ns)) });
        // (Its screen as the build before left it; a blank one where that can't be read.)
        let screen = entry.screen.as_ref().and_then(|file| {
            let bytes = std::fs::read(file).ok();
            let _ = std::fs::remove_file(file);
            olo_rex_vt::snapshot::SnapshotDecoder::decode_all(bytes?, false, None).ok().map(|(term, _)| term)
        });
        let sess = Self::from_spawned(
            entry.pty_id.clone(),
            entry.run,
            entry.personal,
            entry.tree_id.clone(),
            entry.handle.clone(),
            pty,
            entry.cols,
            entry.rows,
            (screen, entry.seq),
            on_event,
            entry.ended,
            job,
            Lifetime::default(),
        )?;
        *sess.input_seen.lock().unwrap_or_else(|e| e.into_inner()) = entry.input_seen.clone();
        Ok(sess)
    }

    #[allow(clippy::too_many_arguments)]
    fn from_spawned(
        pty_id: String,
        run: u64,
        personal: bool,
        tree_id: String,
        handle: String,
        pty: Arc<SpawnedPty>,
        cols: u16,
        rows: u16,
        // (Its screen and the number of its last change, as the build before left them: its
        // changes are numbered on from there, so a terminal's numbers only rise, whichever
        // build tells them.)
        (screen, first_seq): (Option<GhosttyTerminal>, u64),
        on_event: Option<mpsc::Sender<PtyEvent>>,
        ended: Option<crate::pty::HandedEnd>,
        job: Option<Arc<JobTerm>>,
        lifetime: Lifetime,
    ) -> Result<Arc<Self>, PtyError> {
        // (From its fork, on the forking thread, or its start as the build before said it:
        // taken before a start waited its turn there, a shell that failed at once after a
        // busy wait had run long enough to be no failure, and one adopted had no start.)
        let started_ns = pty.started_ns;
        let mut term = match screen {
            Some(term) => term,
            None => GhosttyTerminal::new(cols.max(20), rows.max(5)).map_err(|e| PtyError::Io(io::Error::other(e.to_string())))?,
        };
        // (A copy by kitty's protocol no larger than one kept: the terminal holds it as it
        // comes, 64 MiB by its own default.)
        term.limit_copies(PTY_COPY_MOST);
        let term = Arc::new(Mutex::new(preview::Screen::new(term)));
        let typist = Arc::new(Mutex::new((None, 0)));
        let copy: Arc<Mutex<Option<Kept>>> = Arc::new(Mutex::new(None));
        let handing_over = Arc::new((Mutex::new(Hand::Reading), Condvar::new()));
        let seq = Arc::new(AtomicU64::new(first_seq));
        let human_input = Arc::new(AtomicU64::new(0));
        let wishes: Arc<Mutex<Vec<mpsc::Sender<Snapshot>>>> = Arc::new(Mutex::new(Vec::new()));
        let wishing = Arc::new(AtomicBool::new(false));
        let drawn = Arc::new(AtomicU64::new(0));
        let typed_drawn = Arc::new(AtomicU64::new(0));
        // (One handed over as it had ended, untold: ended here from the first, with its own
        // code, and nothing read of it, its program gone and waited for.)
        let alive = Arc::new(AtomicBool::new(ended.is_none()));
        let exit_code = Arc::new(Mutex::new(ended.map(|e| e.code)));
        let lived = Arc::new(Mutex::new(ended.and_then(|e| e.lived_ns).map(Duration::from_nanos)));
        let exit_signal = Arc::new(std::sync::atomic::AtomicI32::new(0));
        let exited = Arc::new(Condvar::new());
        let subscribers: Arc<Mutex<Vec<mpsc::Sender<PtyEvent>>>> = Arc::new(Mutex::new(on_event.into_iter().collect()));
        let (input_tx, input_rx) = mpsc::channel::<Input>();

        // Strictly ordered PTY input writer thread (guarantees keys never shuffle!).
        let write_fd = pty.master.as_raw_fd();
        let writer_alive = alive.clone();
        let writer_pty = pty.clone();
        let (writer_drawn, writer_typed) = (drawn.clone(), typed_drawn.clone());
        let (writer_seq, writer_term, writer_human) = (seq.clone(), term.clone(), human_input.clone());
        std::thread::Builder::new()
            .name(format!("pty-wr-{}", &pty_id[..8.min(pty_id.len())]))
            .spawn(move || {
                while let Ok(input) = input_rx.recv() {
                    let (bytes, told) = match input {
                        Input::Bytes(bytes) => (bytes, None),
                        Input::Checked {
                            bytes, check, before, written,
                            #[cfg(feature = "test-snapshot")]
                            on_dequeue,
                        } => {
                            #[cfg(feature = "test-snapshot")]
                            if let Some(hold) = on_dequeue {
                                hold();
                            }
                            let allowed = writer_term.lock().ok().is_some_and(|term| {
                                Instant::now() < before
                                    && match check {
                                        InputCheck::Stamp(stamp) => writer_seq.load(Ordering::Acquire) == stamp.seq && writer_human.load(Ordering::Acquire) == stamp.human_input,
                                        InputCheck::Answer(stamp, claim) => {
                                            writer_seq.load(Ordering::Acquire) == stamp.seq
                                                && writer_human.load(Ordering::Acquire) == stamp.human_input
                                                && claim.take()
                                        }
                                        InputCheck::Screen(allows, _) => {
                                            let (screen, unfaint) = term.active_bottom_text_unfaint(u16::MAX);
                                            allows(&screen, &unfaint)
                                        }
                                    }
                            });
                            if !allowed {
                                let _ = written.send(false);
                                continue;
                            }
                            (bytes, Some(written))
                        }
                        // (Everything asked before this has been written.)
                        Input::Written(told) => {
                            let _ = told.send(());
                            continue;
                        }
                        Input::TypedWritten => {
                            writer_typed.store(writer_drawn.load(Ordering::Acquire), Ordering::Release);
                            continue;
                        }
                    };
                    if !writer_alive.load(Ordering::Relaxed) {
                        break;
                    }
                    let mut written = 0;
                    while written < bytes.len() {
                        // SAFETY: write to valid master fd held alive by writer_pty.
                        let n = unsafe { libc::write(write_fd, bytes[written..].as_ptr() as *const libc::c_void, bytes.len() - written) };
                        if n > 0 {
                            written += n as usize;
                        } else if n < 0 {
                            let err = io::Error::last_os_error();
                            if err.kind() == io::ErrorKind::Interrupted {
                                continue;
                            }
                            break;
                        } else {
                            break;
                        }
                    }
                    if let Some(told) = told {
                        let _ = told.send(written == bytes.len());
                    }
                }
                drop(writer_pty);
            })
            .map_err(PtyError::Io)?;

        // PTY master reader thread -> updates GhosttyTerminal + broadcasts live chunks.
        let read_fd = pty.master.as_raw_fd();
        let reader_pty = pty.clone();
        let reader_term = term.clone();
        let reader_alive = alive.clone();
        let reader_lifetime = lifetime.clone();
        let (reader_exit, reader_exited, reader_signal) = (exit_code.clone(), exited.clone(), exit_signal.clone());
        let reader_job = job.clone();
        let reader_lived = lived.clone();
        let reader_subs = subscribers.clone();
        // (What the terminal answers to the program's own questions goes to the program
        // as what is typed does, by the one writer.)
        let reader_answers = input_tx.clone();
        let reader_handing_over = handing_over.clone();
        let (reader_typist, reader_copy) = (typist.clone(), copy.clone());
        let reader_drawn = drawn.clone();
        let (reader_seq, reader_wishes, reader_wishing) = (seq.clone(), wishes.clone(), wishing.clone());
        let (r_id, r_tree, r_handle) = (pty_id.clone(), tree_id.clone(), handle.clone());
        let handed_ended = ended.is_some();
        std::thread::Builder::new()
            .name(format!("pty-rd-{}", &pty_id[..8.min(pty_id.len())]))
            .spawn(move || {
                // (Handed over ended: nothing to read, and its end is known.)
                if handed_ended {
                    return;
                }
                // SAFETY: dup fd so File owns a distinct handle while SpawnedPty retains master.
                let dup_fd = unsafe { libc::fcntl(read_fd, libc::F_DUPFD_CLOEXEC, 0) };
                if dup_fd < 0 {
                    reader_lifetime.reader_done(false);
                    reader_alive.store(false, Ordering::Relaxed);
                    reader_term.lock().unwrap_or_else(|e| e.into_inner()).ended();
                    return;
                }
                let mut reader = unsafe {
                    use std::os::fd::FromRawFd;
                    std::fs::File::from_raw_fd(dup_fd)
                };
                let mut buf = [0u8; 16 * 1024];
                // (A copy's number: from the time, so one of a terminal taken up by the next
                // build of the daemon is never the number of one made before it.)
                let mut copies = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_micros() as u64);
                loop {
                    // Asleep until the program writes or ends. Each read is made, put on the
                    // screen and passed on with the hand-over's lock held, and none is made
                    // while a hand-over is under way: the screen saved for the next build has
                    // everything read, and what comes after it stays in the kernel for that
                    // build to read.
                    let mut waits = libc::pollfd { fd: dup_fd, events: libc::POLLIN, revents: 0 };
                    // SAFETY: one valid pollfd, for the descriptor `reader` owns.
                    if unsafe { libc::poll(&mut waits, 1, -1) } < 0 {
                        if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    let (held, let_go) = &*reader_handing_over;
                    let mut handing = held.lock().unwrap_or_else(|e| e.into_inner());
                    while *handing == Hand::Held {
                        handing = let_go.wait(handing).unwrap_or_else(|e| e.into_inner());
                    }
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let chunk = buf[..n].to_vec();
                            // (A job's: kept before anyone is shown it.)
                            if let Some(job) = &reader_job {
                                job.output(&chunk);
                            }
                            // This terminal is the program's: what the program asks of it
                            // (where the cursor is, what it is, a mode, a colour) is
                            // answered here and nowhere else. An app's picture of it is a
                            // mirror, and answers nothing.
                            // What it copies is kept here, for a person's app to take: never
                            // sent to the clients as it is (every client that listens would
                            // have it, whatever terminal it shows), and nothing of a
                            // person's clipboard is ever told the program. (Counted as
                            // drawn under the screen's lock: `screen_since_typed`.)
                            // (Numbered and passed on with the screen held: a snapshot taken
                            // under the same lock holds every write numbered up to its own
                            // number and none after, and each listener hears them in order.)
                            let answered = match reader_term.lock() {
                                Ok(mut t) => {
                                    let answered = t.vt_write_answering(&chunk, PTY_COPY_MOST);
                                    reader_drawn.fetch_add(1, Ordering::AcqRel);
                                    let seq = reader_seq.fetch_add(1, Ordering::AcqRel) + 1;
                                    t.changed();
                                    broadcast(&reader_subs, PtyEvent::Output { pty_id: r_id.clone(), tree_id: r_tree.clone(), handle: r_handle.clone(), seq, bytes: chunk });
                                    // (A snapshot asked in the middle of a sequence, or a
                                    // hand-over reading on to the end of one: done at the
                                    // first write that leaves the screen between them.)
                                    let wished = reader_wishing.load(Ordering::Acquire);
                                    if (wished || *handing == Hand::ReadOn)
                                        && let Ok(bytes) = t.encode_snapshot()
                                    {
                                        if wished {
                                            let (cols, rows) = t.size();
                                            reader_wishing.store(false, Ordering::Release);
                                            let shot = Snapshot { bytes, cols, rows, seq };
                                            for asked in std::mem::take(&mut *reader_wishes.lock().unwrap_or_else(|e| e.into_inner())) {
                                                let _ = asked.send(shot.clone());
                                            }
                                        }
                                        if *handing == Hand::ReadOn {
                                            *handing = Hand::Held;
                                            let_go.notify_all();
                                        }
                                    }
                                    answered
                                }
                                Err(_) => Default::default(),
                            };
                            if !answered.answers.is_empty() {
                                let _ = reader_answers.send(Input::Bytes(answered.answers));
                            }
                            if let Some(copied) = answered.copied {
                                copies += 1;
                                let (id, bytes, too_long) = match copied {
                                    Copied::Text(text) => {
                                        let bytes = text.len() as u64;
                                        *reader_copy.lock().unwrap_or_else(|e| e.into_inner()) = Some(Kept { id: copies, text, at: Instant::now() });
                                        (copies, bytes, false)
                                    }
                                    Copied::TooLong(n) => (copies, n as u64, true),
                                };
                                let typist = reader_typist.lock().unwrap_or_else(|e| e.into_inner()).0.clone();
                                let slot = CopySlot(Arc::downgrade(&reader_copy));
                                broadcast(&reader_subs, PtyEvent::Copied { pty_id: r_id.clone(), tree_id: r_tree.clone(), handle: r_handle.clone(), id, bytes, too_long, typist, slot });
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                #[cfg(test)]
                tests::reader_at_end(&r_handle);
                // (What a job's ceiling held, written: its log whole before its end is told.)
                if let Some(job) = &reader_job {
                    job.flush();
                }
                // (Its end, seen without waiting for its program, with the signal that ended
                // it where one did: waited for below.)
                let mut code = reader_pty.ended_signal();
                if code.is_none() {
                    for _ in 0..20 {
                        std::thread::sleep(Duration::from_millis(25));
                        code = reader_pty.ended_signal();
                        if code.is_some() {
                            break;
                        }
                    }
                }
                // (Waited for, and said to have ended, only while the terminal isn't being
                // handed to the daemon's next build: one handed over running is that build's to
                // wait for, with its own code. Waited for here meanwhile, it had none there. The
                // exec ends this thread; a hand-over undone lets it go on. A hand-over reading
                // on to the end of a sequence is let go at once: there is no more to read, and
                // it would wait out its bound for a sequence that can't end.)
                let (held, let_go) = &*reader_handing_over;
                let mut handing = held.lock().unwrap_or_else(|e| e.into_inner());
                while *handing != Hand::Reading {
                    if *handing == Hand::ReadOn {
                        *handing = Hand::Held;
                        let_go.notify_all();
                    }
                    #[cfg(test)]
                    tests::reader_waits_at_end(&r_handle);
                    handing = let_go.wait(handing).unwrap_or_else(|e| e.into_inner());
                }
                // (A job's is left to its job's thread to wait for, once its end is saved, as a
                // job's own child's is: waited for here first, an update between the two left
                // the next build nothing to read its end from, and that thread, reading it
                // after, nothing but a number another process may have by then.)
                if code.is_some() && reader_job.is_none() {
                    code = reader_pty.try_wait_signal().or(code);
                }
                reader_lifetime.reader_done(code.is_some());
                let (final_code, by_signal) = code.unwrap_or((-1, None));
                if let Some(sig) = by_signal {
                    reader_signal.store(sig, Ordering::Relaxed);
                }
                // (Before its code: whoever sees the code sees how long it ran.)
                if let (Some(started), Ok(mut l)) = (started_ns, reader_lived.lock()) {
                    *l = Some(Duration::from_nanos(crate::pty::monotonic_ns().saturating_sub(started)));
                }
                if let Ok(mut ec) = reader_exit.lock() {
                    *ec = Some(final_code);
                }
                reader_exited.notify_all();
                reader_alive.store(false, Ordering::Relaxed);
                reader_term.lock().unwrap_or_else(|e| e.into_inner()).ended();
                drop(handing);
                // (What it copied goes with it.)
                *reader_copy.lock().unwrap_or_else(|e| e.into_inner()) = None;
                broadcast(&reader_subs, PtyEvent::Exited { pty_id: r_id, tree_id: r_tree, handle: r_handle, code: final_code });
            })
            .map_err(PtyError::Io)?;

        Ok(Arc::new(Self {
            pty_id,
            run,
            personal,
            tree_id,
            handle,
            pid: pty.pid as u32,
            pty,
            term,
            input_tx,
            alive,
            lifetime,
            exit_code,
            exit_signal,
            exited,
            job,
            last_proc: Mutex::new(None),
            subscribers,
            handing_over,
            end_claimed: AtomicBool::new(false),
            seq,
            human_input,
            wishes,
            wishing,
            typing: Mutex::new(()),
            input_seen: Mutex::new(Vec::new()),
            typist,
            copy,
            size: Mutex::new((cols, rows, 0, 0)),
            lived,
            drawn,
            typed_drawn,
        }))
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// Waits for its program to end (its terminal read to its end), and its exit code: the
    /// workload's, through its init; 128 and the signal where a signal ended it.
    pub fn wait_exit(&self) -> i32 {
        let mut code = self.exit_code.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(code) = *code {
                return code;
            }
            code = self.exited.wait(code).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Whether its program waits at its terminal (`crate::job::waits_at_its_terminal`):
    /// looked at once, in `/proc`.
    pub fn waits_at_its_terminal(&self) -> bool {
        self.is_alive() && crate::job::waits_at_its_terminal(self.pid as i32, self.pty.master.as_raw_fd(), self.pty.slave_rdev)
    }

    /// [`Self::wait_exit`], with the signal that ended its program where one did.
    pub fn wait_end(&self) -> (i32, Option<i32>) {
        let code = self.wait_exit();
        (code, Some(self.exit_signal.load(Ordering::Relaxed)).filter(|sig| *sig > 0))
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.exit_code.lock().ok().and_then(|g| *g)
    }

    /// How long its program ran, start to end, once ended (see `lived`).
    pub fn lived(&self) -> Option<Duration> {
        self.lived.lock().ok().and_then(|g| *g)
    }

    /// Enqueue bytes in strict FIFO order into the PTY. Refused (`WouldBlock`) while the
    /// terminal is handed to the daemon's next build: taken then, they would be written by
    /// nobody, or written and never answered for, so whoever asks is to ask again.
    /// Written by anything but a person typing (an agent's message, the daemon answering a
    /// question for its program): from now on nobody's desktop is asked for this
    /// terminal's SSH keys, till a person types here again.
    pub fn write_input(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.enqueue(bytes, Some(None), false)
    }

    /// `bytes` queued for the program, in order; `typist`, when given, becomes who last
    /// typed here in the same step, before the program can read them (so what they start
    /// asks the right desktop). Refused (`WouldBlock`) while the terminal is handed to the
    /// daemon's next build: taken then, they would be written by nobody, or written and
    /// never answered for, so whoever asks is to ask again.
    fn enqueue(&self, bytes: Vec<u8>, typist: Option<Option<&str>>, human: bool) -> io::Result<()> {
        let handing = self.handing_over.0.lock().unwrap_or_else(|e| e.into_inner());
        if *handing != Hand::Reading {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "the terminal is being handed to the daemon's next build"));
        }
        if human && !bytes.is_empty() {
            self.human_input.fetch_add(1, Ordering::Release);
        }
        if let Some(typist) = typist
            && !bytes.is_empty()
        {
            let mut now = self.typist.lock().unwrap_or_else(|e| e.into_inner());
            if now.0.as_deref() != typist {
                *now = (typist.map(ToOwned::to_owned), now.1 + 1);
            }
        }
        self.input_tx.send(Input::Bytes(bytes)).map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "pty writer closed"))
    }

    /// A person's unnumbered input, without a viewer ID to remember.
    pub fn write_human_input(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.enqueue(bytes, Some(None), true)
    }

    /// A screen, its width and cursor read together with the revisions that can invalidate input.
    pub fn input_screen(&self) -> Option<InputScreen> {
        let term = self.term.lock().ok()?;
        let text = term.active_bottom_text(u16::MAX, |_| true);
        let stamp = InputScreenStamp { seq: self.seq.load(Ordering::Acquire), human_input: self.human_input.load(Ordering::Acquire) };
        Some(InputScreen { text, cols: term.size().0, cursor: term.active_cursor(), stamp })
    }

    /// Has the program read all input queued at its end of the PTY?
    /// If we cannot see the queue, we cannot confirm a read.
    pub fn input_drained(&self) -> bool {
        let Some(peer) = crate::job::open_peer(self.pty.master.as_raw_fd()) else { return false };
        let mut waiting: libc::c_int = 0;
        // SAFETY: FIONREAD writes an int through the supplied pointer.
        let result = unsafe { libc::ioctl(peer.as_raw_fd(), libc::FIONREAD, &mut waiting) };
        result == 0 && waiting == 0
    }

    /// Write a key only while the screen and the person's input match the observation.
    pub fn write_seen_key(&self, key: &PtyKey, stamp: InputScreenStamp) -> io::Result<bool> {
        let Some(bytes) = self.pressed(key) else { return Ok(false) };
        self.checked_input(bytes, InputCheck::Stamp(stamp))
    }

    /// Send the daemon's answer and Return together, on the observed screen only.
    /// The writer and an explicit answer compete for the same claim.
    pub fn write_seen_answer(&self, choice: usize, stamp: InputScreenStamp, claim: Arc<AnswerClaim>) -> io::Result<bool> {
        if !(1..=9).contains(&choice) {
            return Ok(false);
        }
        self.checked_input(vec![b'0' + choice as u8, b'\r'], InputCheck::Answer(stamp, claim))
    }

    /// An explicit choice has already cancelled any pending automatic answer.
    pub fn write_seen_choice(&self, choice: usize, stamp: InputScreenStamp, claim: Arc<AnswerClaim>) -> io::Result<bool> {
        self.checked_input(format!("{choice}\r").into_bytes(), InputCheck::Answer(stamp, claim))
    }

    /// Paste without Return only while the observed screen and human input still match.
    pub fn paste_seen(&self, text: &str, stamp: InputScreenStamp) -> io::Result<bool> {
        let bytes = if self.input_modes().2 { format!("\x1b[200~{text}\x1b[201~").into_bytes() } else { text.as_bytes().to_vec() };
        self.checked_input(bytes, InputCheck::Stamp(stamp))
    }

    /// Count of writes from a person in this terminal.
    pub fn human_input(&self) -> u64 {
        self.human_input.load(Ordering::Acquire)
    }

    /// Queue the daemon's input only if no key intervened. The writer
    /// still checks the screen when it reaches these bytes.
    pub fn write_checked_input(&self, bytes: Vec<u8>, allows: ScreenAllowsInput, human_input: u64) -> io::Result<bool> {
        self.checked_input(bytes, InputCheck::Screen(allows, human_input))
    }

    fn checked_input(&self, bytes: Vec<u8>, check: InputCheck) -> io::Result<bool> {
        let (written, result) = mpsc::channel();
        let before = Instant::now() + SNAPSHOT_WAIT;
        {
            let handing = self.handing_over.0.lock().unwrap_or_else(|e| e.into_inner());
            if *handing != Hand::Reading {
                return Ok(false);
            }
            // enqueue holds this same lock from counting a person's key
            // through sending it to the one writer. A key that comes
            // after this check therefore goes behind our bytes.
            if let InputCheck::Screen(_, expected) | InputCheck::Answer(InputScreenStamp { human_input: expected, .. }, _) = &check {
                if self.human_input() != *expected {
                    return Ok(false);
                }
                let mut typist = self.typist.lock().unwrap_or_else(|e| e.into_inner());
                if typist.0.is_some() {
                    *typist = (None, typist.1 + 1);
                }
            }
            self.input_tx
                .send(Input::Checked {
                    bytes,
                    check,
                    before,
                    written,
                    #[cfg(feature = "test-snapshot")]
                    on_dequeue: ON_ANSWER_DEQUEUE.take(),
                })
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "pty writer closed"))?;
        }
        result.recv_timeout(before.saturating_duration_since(Instant::now())).map_err(|e| io::Error::new(io::ErrorKind::TimedOut, e))
    }

    /// Bytes a client numbers (`writer`'s write `seq`, counted from 1) are written once:
    /// the same write come again, or an earlier one, is taken as written. A client sends
    /// a write again when its answer never came, and can't know whether it was written.
    /// `typed`: a person typed them (keys, a paste), so the terminal's keys are theirs from
    /// now on; false for what the client's terminal answers of itself, which changes
    /// nothing. A write sent again changes nothing either. `keys`: the keys pressed among
    /// them, put as the program asked to be told them ([`PtySession::keyed`]). The kitty
    /// keyboard flags they were put by (0: as they came) and whether this
    /// call queued any bytes.
    pub fn write_input_once(&self, writer: &str, seq: u64, bytes: Vec<u8>, typed: bool, keys: &[PtyKey]) -> io::Result<(u8, bool)> {
        let (bytes, flags) = self.keyed(bytes, keys);
        let mut seen = self.input_seen.lock().unwrap_or_else(|e| e.into_inner());
        let at = seen.iter().position(|(who, _)| who == writer);
        if at.is_some_and(|at| seq <= seen[at].1) {
            return Ok((flags, false));
        }
        let wrote = !bytes.is_empty();
        self.enqueue(bytes, typed.then_some(Some(writer)), typed)?;
        if let Some(at) = at {
            seen.remove(at);
        }
        seen.push((writer.to_owned(), seq));
        // (One a client that ever typed here; the oldest go.)
        if seen.len() > 64 {
            seen.remove(0);
        }
        Ok((flags, wrote))
    }

    /// `bytes` with the keys among them (`keys`) put as the program asked to be told them,
    /// by libghostty's encoder set from this terminal as it stands now (the kitty keyboard
    /// flags the program pushed, its cursor and keypad modes), and the flags. Where the
    /// program asked for nothing (flags 0) they are xterm's legacy bytes, as the client
    /// made them. A client's spans are its word, checked: where they don't fit the bytes
    /// ([`PtyKey::fits`]) or name a key the encoder doesn't know, every byte is written as
    /// it came; a key the encoder makes nothing of keeps the client's bytes. Never a byte
    /// that is neither the client's nor the encoder's for that key.
    pub fn keyed(&self, bytes: Vec<u8>, keys: &[PtyKey]) -> (Vec<u8>, u8) {
        if keys.is_empty() || !PtyKey::fits(keys, &bytes) || !keys.iter().all(|k| KeyEncoder::knows(&k.key)) {
            return (bytes, 0);
        }
        let Some((mut encoder, flags)) = self.encoder() else { return (bytes, 0) };
        if flags == 0 {
            return (bytes, 0);
        }
        let mut out = Vec::with_capacity(bytes.len() + 8 * keys.len());
        let mut from = 0;
        for k in keys {
            let (at, end) = (k.at as usize, k.at as usize + k.len as usize);
            out.extend_from_slice(&bytes[from..at]);
            match encode(&mut encoder, k) {
                Some(said) => out.extend_from_slice(&said),
                None => out.extend_from_slice(&bytes[at..end]),
            }
            from = end;
        }
        out.extend_from_slice(&bytes[from..]);
        (out, flags)
    }

    /// The bytes for `key` alone, as the program asked to be told it: the kitty keyboard
    /// protocol's where it pushed the protocol's flags, else what the key sends in Olo's
    /// terminals ([`xterm_key`], and xterm's encoding as the terminal's modes are). None
    /// for a key the encoder makes nothing of. (`oa key`'s keys with modifiers its table
    /// hasn't: `ctrl-enter`.)
    pub fn pressed(&self, key: &PtyKey) -> Option<Vec<u8>> {
        let (mut encoder, flags) = self.encoder()?;
        if key.text.len() > olo_armada_proto::PTY_KEY_TEXT_MOST {
            return None;
        }
        match flags {
            0 => xterm_key(key).or_else(|| encode(&mut encoder, key)),
            _ => encode(&mut encoder, key),
        }
    }

    /// A key encoder set from this terminal as it stands, and its kitty keyboard flags.
    fn encoder(&self) -> Option<(KeyEncoder, u8)> {
        let mut encoder = KeyEncoder::new().ok()?;
        let term = self.term.lock().ok()?;
        let flags = encoder.set_from_terminal(&term).ok()?;
        Some((encoder, flags))
    }

    /// What its program copied as copy `id` ([`PtyEvent::Copied`]), where that is still
    /// the one kept and no more than [`PTY_COPY_KEPT`] old: kept for another person's app
    /// that shows the terminal, till then.
    pub fn copied(&self, id: u64) -> Option<Vec<u8>> {
        let mut kept = self.copy.lock().unwrap_or_else(|e| e.into_inner());
        if kept.as_ref().is_some_and(|c| c.at.elapsed() >= PTY_COPY_KEPT) {
            *kept = None;
        }
        kept.as_ref().filter(|c| c.id == id).map(|c| c.text.clone())
    }

    /// Who last typed here, if a person did and nothing else has written since, and the
    /// turn they have typed in since (see `typist`).
    pub fn typist(&self) -> Option<(String, u64)> {
        let now = self.typist.lock().unwrap_or_else(|e| e.into_inner());
        now.0.clone().map(|who| (who, now.1))
    }

    /// Resize both the kernel PTY and the in-process `GhosttyTerminal`. A cell size of 0
    /// is "as it was". Nothing is done where nothing changes: the program is told of a new
    /// size (SIGWINCH) only when there is one. (Every attach set the size again with no
    /// cell size, after a resize that had one: the program was told its window changed
    /// each time its agent was selected or the app connected again, and a shell drawing
    /// its line again under the person's typing left stray letters.)
    pub fn resize(&self, cols: u16, rows: u16, cell_w: u16, cell_h: u16) -> io::Result<()> {
        let mut size = self.size.lock().unwrap_or_else(|e| e.into_inner());
        let (cell_w, cell_h) = if cell_w == 0 || cell_h == 0 { (size.2, size.3) } else { (cell_w, cell_h) };
        if *size == (cols, rows, cell_w, cell_h) {
            return Ok(());
        }
        // (The screen first, numbered and passed on, then its program told, as a terminal
        // of its own does: a program that draws again at once for its new size is read
        // into a screen of that size. Told first, a quick repaint could be read into the
        // old one.)
        if let Ok(mut t) = self.term.lock() {
            let (c, r) = (cols.max(20), rows.max(5));
            if t.resize(c, r, cell_w as u32, cell_h as u32).is_ok() {
                let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
                t.changed();
                broadcast(&self.subscribers, PtyEvent::Resized { pty_id: self.pty_id.clone(), tree_id: self.tree_id.clone(), handle: self.handle.clone(), seq, cols: c, rows: r });
            }
        }
        self.pty.resize(cols, rows, cell_w, cell_h)?;
        *size = (cols, rows, cell_w, cell_h);
        Ok(())
    }

    /// The colours the person sees this terminal in (their app's theme), for a program
    /// that asks what they are: one that picks its own colours by the ground's (light or
    /// dark) is told the ground it is really drawn on.
    /// (Each colour `[r, g, b]`; `palette` the sixteen ANSI ones, fewer leaving the rest
    /// as they are.)
    pub fn set_colors(&self, foreground: [u8; 3], background: [u8; 3], cursor: Option<[u8; 3]>, palette: &[[u8; 3]]) -> io::Result<()> {
        let rgb = |[r, g, b]: [u8; 3]| olo_rex_vt::Rgb::new(r, g, b);
        let mut theme = olo_rex_vt::TerminalTheme { foreground: rgb(foreground), background: rgb(background), cursor: cursor.map(rgb), ..Default::default() };
        for (slot, color) in theme.palette.iter_mut().zip(palette.iter().take(16)) {
            *slot = rgb(*color);
        }
        let mut term = self.term.lock().map_err(|_| io::Error::other("the terminal's lock is poisoned"))?;
        term.apply_theme(&theme).map_err(|e| io::Error::other(e.to_string()))?;
        term.changed();
        Ok(())
    }

    /// Its screen and history as they stand, a lossless `GHOSTSNP` snapshot, with the
    /// number of the last change it holds. In the middle of a sequence (a program's write
    /// split between two reads: half a colour, half a character) libghostty encodes none:
    /// it is taken at the end of the first write after that leaves the screen between
    /// sequences, waited for `within` at most. A program that ended in the middle of one
    /// never ends it: its screen is taken with the sequence cut ([`CANCEL`]).
    /// (Refused at once, as it was, an app showing another agent kept that one's screen
    /// and wrote this one's output over it, and one connecting again kept the screen from
    /// before, till a resize had the program draw all of it again.)
    pub fn snapshot(&self, within: Duration) -> io::Result<Snapshot> {
        let asked = {
            let t = self.term.lock().map_err(|_| io::Error::other("the terminal's lock is poisoned"))?;
            if let Ok(bytes) = t.encode_snapshot() {
                let (cols, rows) = t.size();
                return Ok(Snapshot { bytes, cols, rows, seq: self.seq.load(Ordering::Acquire) });
            }
            if !self.is_alive() {
                drop(t);
                return self.cut_snapshot();
            }
            // (Asked with the screen held: the reader's next write sees it.)
            let (asked, answered) = mpsc::channel();
            self.wishes.lock().unwrap_or_else(|e| e.into_inner()).push(asked);
            self.wishing.store(true, Ordering::Release);
            answered
        };
        #[cfg(feature = "test-snapshot")]
        let within = ON_SNAPSHOT_WAIT.take().map_or(within, |release| release());
        match asked.recv_timeout(within) {
            Ok(shot) => Ok(shot),
            Err(_) if !self.is_alive() => self.cut_snapshot(),
            Err(_) => Err(io::Error::other(format!("its program has been in the middle of writing a sequence for {} s", within.as_secs_f32()))),
        }
    }

    /// The screen with the sequence it is in the middle of cut ([`CANCEL`], numbered and
    /// passed on as the program's own writes are, so every copy of it is the same), then
    /// its snapshot.
    fn cut_snapshot(&self) -> io::Result<Snapshot> {
        let mut t = self.term.lock().map_err(|_| io::Error::other("the terminal's lock is poisoned"))?;
        if t.encode_snapshot().is_err() {
            t.vt_write(CANCEL);
            let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
            t.changed();
            broadcast(&self.subscribers, PtyEvent::Output { pty_id: self.pty_id.clone(), tree_id: self.tree_id.clone(), handle: self.handle.clone(), seq, bytes: CANCEL.to_vec() });
        }
        let bytes = t.encode_snapshot().map_err(|e| io::Error::other(e.to_string()))?;
        let (cols, rows) = t.size();
        Ok(Snapshot { bytes, cols, rows, seq: self.seq.load(Ordering::Acquire) })
    }

    /// Plain text of the terminal screen + scrollback tail (zero external polling!).
    pub fn plain_text(&self, max_lines: usize) -> String {
        let Ok(t) = self.term.lock() else { return String::new() };
        let full = t.format(FormatKind::Plain, false, true).unwrap_or_default();
        if max_lines == 0 {
            return full;
        }
        let lines: Vec<&str> = full.lines().collect();
        if lines.len() <= max_lines { full } else { lines[lines.len() - max_lines..].join("\n") }
    }

    /// The whole active screen, for the state and approval-box readers, whatever `rows`
    /// asks: the terminal reads at least `rows` from the foot and then on up until its
    /// `enough` says yes, and this one never does (since 48528d393). Nothing leans on
    /// `rows` today: each reader finds its harness's lines in the whole screen (a
    /// compaction's among its last lines with words, `harness.rs`), 40 rows by default and
    /// cheap to read whole. Reading only the foot is on the TODO.
    pub fn active_bottom_text(&self, rows: u16) -> String {
        let Ok(t) = self.term.lock() else { return String::new() };
        t.active_bottom_text(rows, |_| false)
    }

    /// The active screen's last `rows` rows, `(plain, unfaint)`: as read, and with what is
    /// drawn faint left out as blanks, of one screen (`olo_rex_vt`'s
    /// `active_bottom_text_unfaint`). For whether an input field holds a person's words or
    /// only its program's own hint, told by how it is drawn
    /// (`olo_agent_screen::field_empty_drawn`).
    pub fn active_bottom_text_unfaint(&self, rows: u16) -> (String, String) {
        let Ok(t) = self.term.lock() else { return (String::new(), String::new()) };
        t.active_bottom_text_unfaint(rows)
    }

    /// [`Self::active_bottom_text_unfaint`], and whether that screen was drawn after what
    /// the daemon last typed (`write_message_and_submit`) had reached its program (its words,
    /// for a look before its Return; its Return, for one after): some write of the program's
    /// put on it since. A screen from before can't say what was done with what was typed:
    /// its field drawn empty there is the field as it was.
    pub fn screen_since_typed(&self, rows: u16) -> (String, String, bool) {
        let Ok(t) = self.term.lock() else { return (String::new(), String::new(), false) };
        let (plain, unfaint) = t.active_bottom_text_unfaint(rows);
        // (Read under the screen's lock, which the count is made under: the screen read and
        // its count are one.)
        let mark = self.typed_drawn.load(Ordering::Acquire);
        (plain, unfaint, mark != u64::MAX && self.drawn.load(Ordering::Acquire) > mark)
    }

    /// Live terminal input mode flags (kitty keyboard, mouse tracking, bracketed paste).
    pub fn input_modes(&self) -> (u8, bool, bool) {
        let Ok(t) = self.term.lock() else { return (0, false, false) };
        (t.kitty_keyboard_flags(), t.mouse_tracking(), t.bracketed_paste_mode())
    }

    /// Write a prompt/message using bracketed paste when the terminal has mode 2004 on,
    /// followed by Enter (`\r`) as a separate write so TUIs never swallow Enter as a paste newline.
    pub fn write_message_and_submit(&self, text: &str) -> io::Result<()> {
        self.type_and_submit(text, None, None).map(|_| ())
    }

    /// [`Self::write_message_and_submit`], its screen looked at once just before its Return
    /// is queued: `look` is given it as [`Self::screen_since_typed`] reads it, drawn since its
    /// words were written or not, to judge before anything its Return makes can be drawn.
    pub fn write_message_and_submit_looking(&self, text: &str, look: ScreenLook<'_>) -> io::Result<()> {
        self.type_and_submit(text, Some(look), None).map(|_| ())
    }

    /// Both the paste and Return must follow the same last human key.
    /// Check the screen separately at the writer for each.
    pub fn write_checked_prompt(&self, text: &str, look: ScreenLook<'_>, human_input: u64, may_paste: ScreenAllowsInput, may_submit: ScreenAllowsInput) -> io::Result<PromptWrite> {
        self.type_and_submit(text, Some(look), Some((human_input, may_paste, may_submit)))
    }

    fn type_and_submit(&self, text: &str, look: Option<ScreenLook<'_>>, checks: Option<(u64, ScreenAllowsInput, ScreenAllowsInput)>) -> io::Result<PromptWrite> {
        let _one_at_a_time = self.typing.lock().unwrap_or_else(|e| e.into_inner());
        let (_, _, bracketed_paste) = self.input_modes();
        let clean = text.trim_end_matches(['\r', '\n']);
        let body_bytes = if bracketed_paste { format!("\x1b[200~{clean}\x1b[201~").into_bytes() } else { clean.as_bytes().to_vec() };
        // (Its marks are taken by the one writer, in order, as it writes: once its words
        // are written, for the look just before its Return; and again just before its Return
        // is written, for every look after. A mark stored after the Return was written
        // missed what the reader drew between that write and the storing: a harness that
        // answers a Return with one draw and rests was never drawn since, and a line it took
        // was said left as typed (the lead's review, 2026-12-08). Drawn after the Return,
        // nothing is counted before its mark.)
        self.typed_drawn.store(u64::MAX, Ordering::Release);
        if let Some((human_input, may_paste, _)) = checks {
            if !self.write_checked_input(body_bytes, may_paste, human_input)? {
                return Ok(PromptWrite::Blocked);
            }
        } else {
            self.write_input(body_bytes)?;
        }
        let _ = self.input_tx.send(Input::TypedWritten);
        std::thread::sleep(Duration::from_millis(80));
        if let Some(look) = look {
            let (plain, unfaint, since) = self.screen_since_typed(u16::MAX);
            look(&plain, &unfaint, since);
        }
        let _ = self.input_tx.send(Input::TypedWritten);
        if let Some((human_input, _, may_submit)) = checks {
            if !self.write_checked_input(b"\r".to_vec(), may_submit, human_input)? {
                return Ok(PromptWrite::Drafted);
            }
        } else {
            self.write_input(b"\r".to_vec())?;
        }
        Ok(PromptWrite::Submitted)
    }

    /// Subscribe to live `PtyEvent`s from this PTY.
    pub fn subscribe(&self, tx: mpsc::Sender<PtyEvent>) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.push(tx);
        }
    }

    /// Its run's process tree and what it takes (CPU%, RSS, process count, cwd, foreground
    /// program), as `procs` read them: one reading serves every terminal a look reads. Its CPU
    /// share is counted from its last sample's reading to this one.
    pub fn sample_resources(&self, procs: &ProcTable) -> (ProcSnapshot, ResourceStats) {
        let prev = self.last_proc.lock().ok().and_then(|g| *g).map(|(ticks, at)| (ticks, procs.at.saturating_duration_since(at).as_secs_f64()));
        let (snap, stats) = procs.tree_stats(self.pid, prev);
        if snap.alive
            && let Ok(mut g) = self.last_proc.lock()
        {
            *g = Some((snap.total_ticks, procs.at));
        }
        (snap, stats)
    }

    /// Ends the run, all of it: `SIGTERM` to its init (which ends everything below it:
    /// [`crate::init`]) and its process group, and after `grace` `SIGKILL` to every process
    /// still below the init, then to the init itself, last (while it lives, what is orphaned
    /// as the others are killed comes back to it, and is found).
    pub fn terminate(&self, grace: Duration) {
        if !self.is_alive() {
            return;
        }
        self.pty.signal(libc::SIGTERM);
        let deadline = Instant::now() + grace;
        while self.is_alive() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        if self.is_alive() {
            crate::tree::kill_descendants(self.pid as i32);
            self.pty.signal(libc::SIGKILL);
        }
    }

    /// Prepare a `HandoffEntry` for `SIGURG` hot-upgrade `exec`: reading stops here (what
    /// the program writes from now on waits in the kernel for the build that takes over),
    /// and the screen as it stands is saved in `dir` for that build to start from. A
    /// terminal whose program has ended is handed over only where its end isn't told here
    /// ([`Self::claim_end`]), with its code, for that build to tell; none where it is.
    /// (One terminal's [`PtyManager::prepare_all_handoffs`].)
    pub fn prepare_handoff(&self, dir: &std::path::Path) -> Option<HandoffEntry> {
        prepare_handoffs(&[self], dir).pop()
    }

    /// A hand-over's first step: nothing more is taken to be typed, and nothing more read
    /// (a message being typed is typed to its Enter first). None where its program has
    /// ended and its end is told here: nothing to hand over.
    fn hold_for_handoff(&self) -> Option<Held> {
        let typing = self.typing.lock().unwrap_or_else(|e| e.into_inner());
        {
            // (Running, or ended, read under the lock its reader says it ended under, and an
            // end is claimed under: told here or by the next build, never by both or neither.
            // An end told here leaves nothing to hand over; one the watch hadn't looked at yet
            // was lost to the next build's "lost its terminal", its code -1.)
            let mut hand = self.handing_over.0.lock().unwrap_or_else(|e| e.into_inner());
            if !self.is_alive() && self.end_claimed.load(Ordering::SeqCst) {
                return None;
            }
            *hand = Hand::Held;
        }
        drop(typing);
        let ended = (!self.is_alive()).then(|| crate::pty::HandedEnd { code: self.exit_code().unwrap_or(-1), lived_ns: self.lived().map(|d| d.as_nanos() as u64) });
        let written = ended.is_none().then(|| {
            let (told, written) = mpsc::channel();
            self.input_tx.send(Input::Written(told)).ok().map(|()| written)
        });
        Some(Held { ended, written: written.flatten() })
    }

    /// Its second: a screen in the middle of a sequence reads on to the sequence's end
    /// (libghostty encodes no screen in the middle of one, and the next build would start
    /// from a blank screen); whether it does.
    fn read_on_for_handoff(&self) -> bool {
        let (held, let_go) = &*self.handing_over;
        let mut hand = held.lock().unwrap_or_else(|e| e.into_inner());
        let between = self.term.lock().map(|t| t.encode_snapshot().is_ok()).unwrap_or(true);
        if between || !self.is_alive() {
            return false;
        }
        *hand = Hand::ReadOn;
        let_go.notify_all();
        true
    }

    /// Its third: read on till between sequences, or `deadline`, and then held where it is.
    fn held_by(&self, deadline: Instant) {
        #[cfg(test)]
        let deadline = tests::read_deadline(deadline);
        let (held, let_go) = &*self.handing_over;
        let mut hand = held.lock().unwrap_or_else(|e| e.into_inner());
        while *hand == Hand::ReadOn {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                *hand = Hand::Held;
                break;
            }
            hand = let_go.wait_timeout(hand, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Its last: its entry, with its screen saved in `dir`. Still in the middle of a
    /// sequence at the hand-over's bound, the sequence is cut ([`CANCEL`]): the next build
    /// starts from everything drawn before it, and what is left of it, read there, is drawn
    /// as text till the program draws over it. `ended`: its program's end, untold here.
    fn handoff_entry(&self, dir: &std::path::Path, ended: Option<crate::pty::HandedEnd>) -> HandoffEntry {
        // (A job's held output written now, its reader held: the next build keeps on from
        // the log's end.)
        if let Some(job) = &self.job {
            job.flush();
        }
        let shot = self.snapshot(Duration::ZERO).or_else(|_| self.cut_snapshot()).ok();
        let (cols, rows) = shot.as_ref().map_or_else(|| self.term.lock().map(|t| t.size()).unwrap_or((120, 40)), |s| (s.cols, s.rows));
        let seq = shot.as_ref().map_or_else(|| self.seq.load(Ordering::Acquire), |s| s.seq);
        let screen = shot.and_then(|shot| {
            use std::io::Write as _;
            use std::os::unix::fs::OpenOptionsExt as _;
            let file = dir.join(format!("handoff-{}.screen", self.pty_id));
            // (What an agent's terminal showed is the account's alone.)
            let mut out = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&file).ok()?;
            out.write_all(&shot.bytes).ok()?;
            Some(file)
        });
        let input_seen = self.input_seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
        HandoffEntry {
            pty_id: self.pty_id.clone(),
            tree_id: self.tree_id.clone(),
            handle: self.handle.clone(),
            master_fd: self.pty.prepare_for_exec(),
            pid: self.pid,
            cols,
            rows,
            screen,
            input_seen,
            run: self.run,
            personal: self.personal,
            started_ns: self.pty.started_ns.unwrap_or(0),
            seq,
            ended,
        }
    }

    /// Whether a look at its program's end may go on: never while the terminal is being
    /// handed to the daemon's next build, which tells the end instead (handed over as ended:
    /// [`Self::hold_for_handoff`]). A look that `tells` it claims it: the terminal isn't
    /// handed over after that. One that tells nothing (its run's record not yet saved by
    /// its start) leaves it to the next look, or to the next build where a hand-over comes
    /// first.
    pub fn claim_end(&self, tells: bool) -> bool {
        let handing = self.handing_over.0.lock().unwrap_or_else(|e| e.into_inner());
        if *handing != Hand::Reading {
            return false;
        }
        if tells {
            self.end_claimed.store(true, Ordering::SeqCst);
        }
        true
    }

    /// The claim of a look that couldn't save the end it claimed, given back: it told
    /// nothing. The end is the next look's to tell, or the next build's where a hand-over
    /// comes first. (An update waits for the look under way before it hands over.)
    pub fn unclaim_end(&self) {
        let _handing = self.handing_over.0.lock().unwrap_or_else(|e| e.into_inner());
        self.end_claimed.store(false, Ordering::SeqCst);
    }

    /// The hand-over didn't happen (the next build couldn't be run): reading goes on here,
    /// and the terminal is this daemon's alone again (not passed to what it starts next).
    pub fn resume_after_handoff(&self) {
        crate::pty::set_cloexec(self.pty.master.as_raw_fd(), true);
        *self.handing_over.0.lock().unwrap_or_else(|e| e.into_inner()) = Hand::Reading;
        self.handing_over.1.notify_all();
    }
}

/// A terminal held for a hand-over ([`PtySession::hold_for_handoff`]): its program's end,
/// where it has ended untold here (told by the next build, with its code), and what tells
/// when what was taken to be typed has been written to its program (a write the next build
/// doesn't know of would be asked again and written twice, one never written lost): none
/// where it has ended.
struct Held {
    ended: Option<crate::pty::HandedEnd>,
    written: Option<mpsc::Receiver<()>>,
}

/// The hand-over of `sessions`, all at once: each step for every terminal before the
/// next, each wait one for all of them, so an update is held [`HANDOFF_WRITTEN`] and
/// [`HANDOFF_READ_ON`] at most however many terminals there are. (Each terminal waited
/// its own 500 ms for what was typed to be written, one after another: forty whose
/// programs read nothing held an update 20 s.)
fn prepare_handoffs(sessions: &[&PtySession], dir: &std::path::Path) -> Vec<HandoffEntry> {
    let held: Vec<_> = sessions.iter().filter_map(|s| s.hold_for_handoff().map(|h| (*s, h))).collect();
    // (A program that reads nothing leaves the terminal's input full: not waited on past
    // the bound.)
    let by = Instant::now() + HANDOFF_WRITTEN;
    for told in held.iter().filter_map(|(_, h)| h.written.as_ref()) {
        let _ = told.recv_timeout(by.saturating_duration_since(Instant::now()));
    }
    let reading_on: Vec<_> = held.iter().filter(|(s, _)| s.read_on_for_handoff()).collect();
    let by = Instant::now() + HANDOFF_READ_ON;
    for (s, _) in reading_on {
        s.held_by(by);
    }
    held.into_iter().map(|(s, h)| s.handoff_entry(dir, h.ended)).collect()
}

fn broadcast(subs: &Mutex<Vec<mpsc::Sender<PtyEvent>>>, ev: PtyEvent) {
    if let Ok(mut list) = subs.lock() {
        list.retain(|tx| tx.send(ev.clone()).is_ok());
    }
}

/// A process another thread asks the forking thread to start, and where its answer goes;
/// none only wakes that thread.
type SpawnAsk = Option<Box<dyn FnOnce(&PtyManager) + Send>>;

// A rejected send leaves the request here. Once accepted, a lost reply
// tells us nothing about whether the forking thread started a child.
fn checked_ask<T, E>(submit: impl FnOnce(mpsc::Sender<Checked<T>>) -> Result<(), E>) -> Checked<T> {
    let gone = || PtyError::Io(io::Error::other("the daemon isn't starting processes now"));
    let (answer, answered) = mpsc::channel();
    submit(answer).map_err(|_| LaunchFailure::NoFork(gone()))?;
    answered.recv().map_err(|_| LaunchFailure::Unknown(gone()))?
}

fn checked_launch<P, G, S>(running: Option<u32>, acquire: impl FnOnce() -> Checked<(P, G)>, register: impl FnOnce(P) -> Result<S, PtyError>) -> Checked<S> {
    if let Some(pid) = running {
        return Err(LaunchFailure::NoFork(PtyError::Running(pid)));
    }
    // Keep the count through registration, including cleanup on a late collision.
    let (pty, _untabled) = acquire()?;
    register(pty).map_err(LaunchFailure::Unknown)
}

type UntabledCount = Arc<(Mutex<usize>, Condvar)>;

/// The manager lends this identity once, before the reader starts. The directory
/// is the one requested at launch. Neither chdir nor exec is confirmed here.
pub struct LaunchIdentity<'a> {
    pty_id: &'a str,
    tree_id: &'a str,
    handle: &'a str,
    run: u64,
    cwd: &'a std::path::Path,
}

impl LaunchIdentity<'_> {
    pub fn pty_id(&self) -> &str {
        self.pty_id
    }

    pub fn tree_id(&self) -> &str {
        self.tree_id
    }

    pub fn handle(&self) -> &str {
        self.handle
    }

    pub fn run(&self) -> u64 {
        self.run
    }

    pub fn cwd(&self) -> &std::path::Path {
        self.cwd
    }
}

/// What first ended observation of this terminal. Only Exited confirms an exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalEnd {
    Exited,
    ReaderLost,
    Replaced,
}

#[derive(Clone, Default)]
struct Lifetime(Option<Arc<dyn Fn(TerminalEnd) + Send + Sync>>);

impl Lifetime {
    fn finish(&self, end: TerminalEnd) {
        if let Some(observer) = &self.0 {
            observer(end);
        }
    }

    fn reader_done(&self, confirmed: bool) {
        self.finish(if confirmed { TerminalEnd::Exited } else { TerminalEnd::ReaderLost });
    }
}

/// Registry of all live PTY sessions owned by `olo-armadad`, keyed by `(tree_id, handle)`.
pub struct PtyManager {
    sessions: Mutex<HashMap<(String, String), Arc<PtySession>>>,
    /// Jobs' terminals, by their job's id: a table of the job runner's own, reached by
    /// [`Self::job_spawn`], [`Self::job_get`], [`Self::job_remove`] and [`Self::job_all`]
    /// alone. Nothing that finds an agent's terminal ([`Self::get`], [`Self::all`],
    /// [`Self::remove`], [`Self::find_owner_for_pid`]) finds one of these: no answer, message,
    /// stop or read meant for an agent reaches a job.
    jobs: Mutex<HashMap<String, Arc<PtySession>>>,
    /// The one thread that forks, once a thread has said it is
    /// ([`PtyManager::fork_on_this_thread`]); until then each thread forks what it starts.
    forker: std::sync::OnceLock<std::thread::ThreadId>,
    /// What the other threads ask the forking thread to start.
    asks: mpsc::Sender<SpawnAsk>,
    asked: Mutex<mpsc::Receiver<SpawnAsk>>,
    /// How many terminals have joined (started here or adopted), and what wakes whoever
    /// sleeps until one does ([`PtyManager::wait_for_another`]): what watches the
    /// terminals has nothing to wake for while none lives.
    joined: (Mutex<u64>, Condvar),
    /// How many terminals the forking thread has started and answered that their asker
    /// hasn't put in its table yet, and what wakes whoever waits for none
    /// ([`PtyManager::wait_tabled`]): a hand-over prepared meanwhile left that terminal out,
    /// and it closed with the exec, its run hung up.
    untabled: UntabledCount,
}

impl Default for PtyManager {
    fn default() -> Self {
        let (asks, asked) = mpsc::channel();
        Self {
            sessions: Mutex::new(HashMap::new()),
            jobs: Mutex::new(HashMap::new()),
            forker: std::sync::OnceLock::new(),
            asks,
            asked: Mutex::new(asked),
            joined: (Mutex::new(0), Condvar::new()),
            untabled: Arc::new((Mutex::new(0), Condvar::new())),
        }
    }
}

/// A terminal the forking thread started for another, counted in
/// [`PtyManager::untabled`] till this is dropped: once its asker has put it in its table, or
/// given it up.
struct Untabled(UntabledCount);

impl Drop for Untabled {
    fn drop(&mut self) {
        let (count, tabled) = &*self.0;
        let mut n = count.lock().unwrap_or_else(|e| e.into_inner());
        *n = n.saturating_sub(1);
        if *n == 0 {
            tabled.notify_all();
        }
    }
}

impl PtyManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// From now on every process this manager starts is forked by the calling thread, which
    /// serves the other threads' asks in [`PtyManager::serve_spawns`]. For the daemon's main
    /// thread. A run's init ends it as its parent ends (`PR_SET_PDEATHSIG`), which goes by
    /// the *thread* that forked, not by its process: an agent forked by the thread serving
    /// one client was killed as that client went away (six of eight shells started with `oa
    /// start`, 2026-12-04, when bwrap's `--die-with-parent` did it), and one that outlived it
    /// only by luck. The main thread lasts as
    /// long as the daemon and is the one that re-executes for an update, so what it forked
    /// is still its own afterwards.
    pub fn fork_on_this_thread(&self) {
        let _ = self.forker.set(std::thread::current().id());
    }

    /// Forks what other threads ask to be started, on the calling thread, until it is woken
    /// ([`PtyManager::wake_forker`]); asleep in between.
    pub fn serve_spawns(&self) {
        let asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
        while let Ok(Some(start)) = asked.recv() {
            start(self);
        }
    }

    // Send the guard with the terminal. Even a successful send can go unread.
    fn answer_checked<T>(&self, answer: mpsc::Sender<Checked<(T, Untabled)>>, spawned: Checked<T>) {
        let reply = spawned.map(|pty| {
            *self.untabled.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            (pty, Untabled(self.untabled.clone()))
        });
        let _ = answer.send(reply);
    }

    /// Waits, `within` at most, till each terminal the forking thread started is in its
    /// table (an agent's, or a job's): before a hand-over is prepared, on the forking thread,
    /// which starts nothing meanwhile. False where one still wasn't.
    pub fn wait_tabled(&self, within: std::time::Duration) -> bool {
        let (count, tabled) = &*self.untabled;
        let n = count.lock().unwrap_or_else(|e| e.into_inner());
        let (n, _) = tabled.wait_timeout_while(n, within, |n| *n > 0).unwrap_or_else(|e| e.into_inner());
        *n == 0
    }

    /// [`PtyManager::serve_spawns`] for `within` at most: while the daemon waits to hand
    /// itself over, what it has in service may start an agent.
    pub fn serve_spawns_within(&self, within: std::time::Duration) {
        let by = std::time::Instant::now() + within;
        let asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
        while let Ok(Some(start)) = asked.recv_timeout(by.saturating_duration_since(std::time::Instant::now())) {
            start(self);
        }
    }

    /// Has [`PtyManager::serve_spawns`] return, once it has forked what was asked before.
    pub fn wake_forker(&self) {
        let _ = self.asks.send(None);
    }

    /// Starts a run of `tree_id`/`handle`. Refused where one of it is running: the
    /// registry holds one run of each, and one put in over another left that one going,
    /// unknown to the daemon (2026-12-08).
    pub fn spawn(&self, tree_id: String, handle: String, cfg: &PtySpawnConfig, on_event: Option<mpsc::Sender<PtyEvent>>) -> Result<Arc<PtySession>, PtyError> {
        let key = (tree_id, handle);
        checked_launch(self.running(&key), || self.start_checked(cfg), |pty| self.register(key, cfg, on_event, pty, new_id(), Lifetime::default())).map_err(LaunchFailure::into_error)
    }

    /// Start a numbered run. Call `record` on the requesting thread after
    /// acquisition, before the reader can start. Only its returned observer
    /// stays with the terminal. It must only invalidate the binding, without
    /// waiting or calling back into the manager. The reader may hold the
    /// handoff lock. Removal is reported after releasing the registry lock.
    pub fn spawn_recorded<F>(
        &self,
        tree_id: String,
        handle: String,
        cfg: &PtySpawnConfig,
        on_event: Option<mpsc::Sender<PtyEvent>>,
        record: impl FnOnce(LaunchIdentity<'_>) -> F,
    ) -> Result<Arc<PtySession>, LaunchFailure>
    where
        F: Fn(TerminalEnd) + Send + Sync + 'static,
    {
        self.launch((tree_id, handle), cfg, || self.start_checked(cfg), record, |key, pty, id, lifetime| self.register(key, cfg, on_event, pty, id, lifetime))
    }

    fn running(&self, key: &(String, String)) -> Option<u32> {
        self.sessions.lock().unwrap().get(key).filter(|s| s.is_alive()).map(|s| s.pid)
    }

    fn launch<P, G, S, F>(
        &self,
        key: (String, String),
        cfg: &PtySpawnConfig,
        acquire: impl FnOnce() -> Checked<(P, G)>,
        record: impl FnOnce(LaunchIdentity<'_>) -> F,
        install: impl FnOnce((String, String), P, String, Lifetime) -> Result<S, PtyError>,
    ) -> Checked<S>
    where
        F: Fn(TerminalEnd) + Send + Sync + 'static,
    {
        if cfg.run == 0 {
            return Err(LaunchFailure::NoFork(PtyError::Io(io::Error::new(io::ErrorKind::InvalidInput, "a recorded terminal needs a run number"))));
        }
        checked_launch(self.running(&key), acquire, |pty| {
            let id = new_id();
            let observer = record(LaunchIdentity { pty_id: &id, tree_id: &key.0, handle: &key.1, run: cfg.run, cwd: &cfg.cwd });
            let first = std::sync::Once::new();
            let lifetime = Lifetime(Some(Arc::new(move |end| first.call_once(|| observer(end)))));
            install(key, pty, id, lifetime)
        })
    }

    fn register(&self, key: (String, String), cfg: &PtySpawnConfig, on_event: Option<mpsc::Sender<PtyEvent>>, pty: SpawnedPty, id: String, lifetime: Lifetime) -> Result<Arc<PtySession>, PtyError> {
        let sess = PtySession::from_spawned(id, cfg.run, cfg.personal, key.0.clone(), key.1.clone(), Arc::new(pty), cfg.cols, cfg.rows, (None, 0), on_event, None, None, lifetime.clone())
            .inspect_err(|_| lifetime.reader_done(false))?;
        let mut sessions = self.sessions.lock().unwrap();
        // (One started meanwhile: this one ended whole, its group with it, not kept.)
        if let Some(running) = sessions.get(&key).filter(|s| s.is_alive()) {
            let pid = running.pid;
            drop(sessions);
            lifetime.finish(TerminalEnd::Replaced);
            sess.pty.signal(libc::SIGKILL);
            return Err(PtyError::Running(pid));
        }
        let old = sessions.insert(key, sess.clone());
        drop(sessions);
        if let Some(old) = old {
            old.lifetime.finish(TerminalEnd::Replaced);
        }
        self.wake_watchers();
        Ok(sess)
    }

    /// `cfg` started, by the forking thread where one has said it is: counted as not in its
    /// table till what is returned with it is dropped ([`Self::wait_tabled`]).
    fn started_by_forker(&self, cfg: &PtySpawnConfig) -> Result<(SpawnedPty, Option<Untabled>), PtyError> {
        self.start_checked(cfg).map_err(LaunchFailure::into_error)
    }

    fn start_checked(&self, cfg: &PtySpawnConfig) -> Checked<(SpawnedPty, Option<Untabled>)> {
        match self.forker.get() {
            Some(forker) if *forker != std::thread::current().id() => {
                let cfg = cfg.clone();
                let (pty, guard) = checked_ask(|answer| {
                    self.asks.send(Some(Box::new(move |manager| {
                        manager.answer_checked(answer, SpawnedPty::spawn_checked(&cfg));
                    })))
                })?;
                Ok((pty, Some(guard)))
            }
            _ => SpawnedPty::spawn_checked(cfg).map(|pty| (pty, None)),
        }
    }

    /// Start an agent's job without a terminal on the same thread as
    /// its agent. The init's parent-death signal follows that thread
    /// across exec. The job runner owns its start gate and waits for it.
    pub fn spawn_job_command(&self, mut cmd: std::process::Command) -> io::Result<std::process::Child> {
        if self.forker.get().is_none_or(|id| *id == std::thread::current().id()) {
            return cmd.spawn();
        }
        let gone = || io::Error::other("the daemon isn't starting processes now");
        let (answer, answered) = mpsc::channel();
        self.asks.send(Some(Box::new(move |_| {
            let _ = answer.send(cmd.spawn());
        }))).map_err(|_| gone())?;
        answered.recv().map_err(|_| gone())?
    }

    /// Job `job_id` of `tree_id` started on a terminal of its own (`crate::job`), by the
    /// forking thread as every run is (its init ends with the daemon's main thread, and
    /// outlives an update): its terminal, `job:ID` ([`crate::job::job_handle`]), in the
    /// jobs' table alone. Refused where one of it runs.
    pub fn job_spawn(&self, job_id: &str, tree_id: String, cfg: &PtySpawnConfig, on_event: Option<mpsc::Sender<PtyEvent>>) -> Result<Arc<PtySession>, PtyError> {
        if let Some(running) = self.job_get(job_id).filter(|s| s.is_alive()) {
            return Err(PtyError::Running(running.pid));
        }
        // (Counted as not in the table till this returns: `wait_tabled`.)
        let (pty, _untabled) = self.started_by_forker(cfg)?;
        let sess = PtySession::from_spawned(
            new_id(),
            cfg.run,
            false,
            tree_id,
            crate::job::job_handle(job_id),
            Arc::new(pty),
            cfg.cols,
            cfg.rows,
            (None, 0),
            on_event,
            None,
            cfg.job.clone(),
            Lifetime::default(),
        )?;
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).insert(job_id.to_owned(), sess.clone());
        Ok(sess)
    }

    /// Job `job_id`'s terminal, while the job runner has it.
    pub fn job_get(&self, job_id: &str) -> Option<Arc<PtySession>> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).get(job_id).cloned()
    }

    /// Job `job_id`'s terminal `pty_id` taken out of the table (its job has ended).
    pub fn job_remove(&self, job_id: &str, pty_id: &str) -> Option<Arc<PtySession>> {
        let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        if jobs.get(job_id).is_some_and(|s| s.pty_id == pty_id) { jobs.remove(job_id) } else { None }
    }

    /// Every job's terminal.
    pub fn job_all(&self) -> Vec<Arc<PtySession>> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect()
    }

    /// The jobs' hand-over prepared didn't happen: their terminals read on here.
    pub fn resume_jobs_after_handoff(&self, entries: &[JobHandoff]) {
        for job in entries {
            if let Some(file) = &job.entry.screen {
                let _ = std::fs::remove_file(file);
            }
            if let Some(sess) = self.job_get(&job.job_id) {
                sess.resume_after_handoff();
            }
        }
    }

    /// A job's terminal handed over by the build before (`job`), taken up into the jobs'
    /// table with its own (`term`).
    ///
    /// # Safety
    /// `job.entry.master_fd` must be a valid PTY master descriptor inherited from that build.
    pub unsafe fn adopt_job(&self, job: &JobHandoff, term: Arc<JobTerm>, on_event: Option<mpsc::Sender<PtyEvent>>) -> Result<Arc<PtySession>, PtyError> {
        let sess = unsafe { PtySession::adopt(&job.entry, on_event, Some(term)) }?;
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).insert(job.job_id.clone(), sess.clone());
        Ok(sess)
    }

    pub fn get(&self, tree_id: &str, handle: &str) -> Option<Arc<PtySession>> {
        self.sessions.lock().unwrap().get(&(tree_id.to_owned(), handle.to_owned())).cloned()
    }

    pub fn remove(&self, tree_id: &str, handle: &str) -> Option<Arc<PtySession>> {
        self.detach(tree_id, handle, None)
    }

    /// [`Self::remove`] of the terminal `pty_id` only: not one started since in its place.
    pub fn remove_this(&self, tree_id: &str, handle: &str, pty_id: &str) -> Option<Arc<PtySession>> {
        self.detach(tree_id, handle, Some(pty_id))
    }

    fn detach(&self, tree_id: &str, handle: &str, pty_id: Option<&str>) -> Option<Arc<PtySession>> {
        let mut sessions = self.sessions.lock().unwrap();
        let key = (tree_id.to_owned(), handle.to_owned());
        if let Some(id) = pty_id
            && sessions.get(&key)?.pty_id != id
        {
            return None;
        }
        let session = sessions.remove(&key)?;
        drop(sessions);
        session.lifetime.finish(TerminalEnd::Replaced);
        Some(session)
    }

    /// How many terminals have joined so far: read before looking at them, and given to
    /// [`PtyManager::wait_for_another`], so that one that joins meanwhile isn't slept through.
    pub fn joined(&self) -> u64 {
        *self.joined.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sleeps until a terminal has joined that hadn't when `seen` was read
    /// ([`PtyManager::joined`]), or [`PtyManager::wake_watchers`] is called.
    pub fn wait_for_another(&self, seen: u64) {
        let mut joined = self.joined.0.lock().unwrap_or_else(|e| e.into_inner());
        while *joined == seen {
            joined = self.joined.1.wait(joined).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Wakes whoever sleeps in [`PtyManager::wait_for_another`]: a terminal joined, or
    /// they are to look again for a reason of the caller's (it is going away).
    pub fn wake_watchers(&self) {
        *self.joined.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.joined.1.notify_all();
    }

    pub fn all(&self) -> Vec<Arc<PtySession>> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect()
    }

    /// Identify which live managed agent owns `peer_pid` by walking Linux `/proc/<pid>/stat`
    /// ancestor PIDs, process groups, and session IDs (kernel-backed, immune to env-var spoofing).
    pub fn find_owner_for_pid(&self, peer_pid: u32) -> Option<(String, String)> {
        if peer_pid == 0 {
            return None;
        }
        let sessions = self.all();
        if sessions.is_empty() {
            return None;
        }
        let mut by_pid: HashMap<u32, (String, String)> = HashMap::with_capacity(sessions.len());
        for s in &sessions {
            if s.is_alive() {
                by_pid.insert(s.pid, (s.tree_id.clone(), s.handle.clone()));
            }
        }
        if by_pid.is_empty() {
            return None;
        }
        let mut cur = peer_pid;
        for _ in 0..48 {
            if let Some(owner) = by_pid.get(&cur) {
                return Some(owner.clone());
            }
            let Some((ppid, pgrp, sid)) = read_proc_lineage(cur) else { break };
            if let Some(owner) = by_pid.get(&pgrp).or_else(|| by_pid.get(&sid)) {
                return Some(owner.clone());
            }
            if ppid <= 1 || ppid == cur {
                break;
            }
            cur = ppid;
        }
        None
    }

    pub fn prepare_all_handoffs(&self, dir: &std::path::Path) -> Vec<HandoffEntry> {
        self.prepare_handoffs_with_jobs(dir, false).0
    }

    /// [`Self::prepare_all_handoffs`], and with `jobs` every running job's terminal too, as an
    /// agent's (its held output written first), all of them within the one bound. (Each
    /// job's prepared after the agents', on its own, held an update the bound again for each.)
    pub fn prepare_handoffs_with_jobs(&self, dir: &std::path::Path, jobs: bool) -> (Vec<HandoffEntry>, Vec<JobHandoff>) {
        // (Every agent's terminal: one whose program has ended and whose end isn't told
        // here is handed over with its code, for the next build to tell.)
        let agents: Vec<Arc<PtySession>> = self.sessions.lock().unwrap().values().cloned().collect();
        let held: Vec<(String, Arc<PtySession>)> = match jobs {
            true => self.jobs.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|(_, s)| s.is_alive()).map(|(id, s)| (id.clone(), s.clone())).collect(),
            false => Vec::new(),
        };
        let all: Vec<&PtySession> = agents.iter().chain(held.iter().map(|(_, s)| s)).map(|s| &**s).collect();
        // (Each entry its terminal's by its id: a terminal whose end is told here gives none,
        // so the entries are not one a terminal, in order.)
        let job_of: HashMap<&str, &str> = held.iter().map(|(job_id, s)| (s.pty_id.as_str(), job_id.as_str())).collect();
        let (mut entries, mut handed) = (Vec::new(), Vec::new());
        for entry in prepare_handoffs(&all, dir) {
            match job_of.get(entry.pty_id.as_str()) {
                Some(job_id) => handed.push(JobHandoff { job_id: (*job_id).to_owned(), entry }),
                None => entries.push(entry),
            }
        }
        (entries, handed)
    }

    /// The hand-over prepared didn't happen: every terminal reads on here, and the screens
    /// saved for the next build are removed.
    pub fn resume_after_handoff(&self, entries: &[HandoffEntry]) {
        for entry in entries {
            if let Some(file) = &entry.screen {
                let _ = std::fs::remove_file(file);
            }
            if let Some(sess) = self.get(&entry.tree_id, &entry.handle) {
                sess.resume_after_handoff();
            }
        }
    }

    /// Adopt inherited PTYs after a `SIGURG` hot-upgrade.
    ///
    /// # Safety
    /// Each `HandoffEntry::master_fd` must be a valid inherited PTY master descriptor.
    pub unsafe fn adopt_all(&self, entries: &[HandoffEntry], on_event: Option<mpsc::Sender<PtyEvent>>) -> usize {
        let mut count = 0;
        for e in entries {
            if let Ok(sess) = unsafe { PtySession::adopt(e, on_event.clone(), None) } {
                let key = (e.tree_id.clone(), e.handle.clone());
                let old = self.sessions.lock().unwrap_or_else(|p| p.into_inner()).insert(key, sess);
                if let Some(old) = old {
                    old.lifetime.finish(TerminalEnd::Replaced);
                }
                count += 1;
            }
        }
        if count > 0 {
            self.wake_watchers();
        }
        count
    }
}

/// Read `(ppid, pgrp, session_id)` from `/proc/<pid>/stat` on Linux.
fn read_proc_lineage(pid: u32) -> Option<(u32, u32, u32)> {
    let raw = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rparen = raw.rfind(')')?;
    let fields: Vec<&str> = raw[rparen + 2..].split_whitespace().collect();
    // fields[0] = state, fields[1] = ppid, fields[2] = pgrp, fields[3] = session
    if fields.len() < 4 {
        return None;
    }
    let ppid = fields[1].parse::<u32>().ok()?;
    let pgrp = fields[2].parse::<u32>().ok()?;
    let sid = fields[3].parse::<u32>().ok()?;
    Some((ppid, pgrp, sid))
}

#[cfg(test)]
#[path = "../../armada-proto/tests/scratch/mod.rs"]
mod scratch;

#[cfg(test)]
mod launch_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    #[test]
    fn pty_preserves_ordered_input_may_gain_privileges_and_encodes_snapshot() {
        let mgr = PtyManager::new();
        let cfg = PtySpawnConfig {
            argv: vec!["/bin/sh".into(), "-c".into(), "grep NoNewPrivs /proc/self/status; cat".into()],
            cwd: PathBuf::from("/var/tmp"),
            cols: 100,
            rows: 30,
            env: BTreeMap::new(),
            env_strip: Vec::new(),
            allow_token_pool: false,
            init: None,
            supervise: None,
            run: 0,
            personal: false,
            inherit: Default::default(),
            job: None,
            gate: None,
        };
        let sess = mgr.spawn("t1".into(), "w1".into(), &cfg, None).expect("spawn pty");
        // Send 20 sequential chunks back-to-back to verify strict ordering.
        for i in 0..20 {
            sess.write_input(format!("L{i:02}\n").into_bytes()).unwrap();
        }
        std::thread::sleep(Duration::from_millis(250));
        let text = sess.plain_text(100);
        // (A run may gain privileges as the daemon may: no `PR_SET_NO_NEW_PRIVS` of its own,
        // which kept `sudo` from an agent the host's account lets have it.)
        let ours = std::fs::read_to_string("/proc/self/status").unwrap().lines().find(|l| l.starts_with("NoNewPrivs:")).map(|l| l.split_whitespace().last().unwrap_or_default().to_owned()).unwrap();
        assert!(text.lines().any(|l| l.trim_start().starts_with("NoNewPrivs:") && l.trim_end().ends_with(&ours)), "expected NoNewPrivs {ours}, as the daemon's, in the run, got:\n{text}");
        let idx0 = text.find("L00").expect("L00 missing");
        let idx19 = text.find("L19").expect("L19 missing");
        assert!(idx0 < idx19, "expected ordered output, got:\n{text}");

        let snap = sess.snapshot(SNAPSHOT_WAIT).expect("snapshot");
        assert!(!snap.bytes.is_empty());
        assert_eq!((snap.cols, snap.rows), (100, 30));

        let (proc_snap, stats) = sess.sample_resources(&ProcTable::read());
        assert!(proc_snap.alive);
        assert!(stats.proc_count >= 1);

        sess.terminate(Duration::from_millis(300));
        assert!(!sess.is_alive());
    }

    /// A job's terminal is in the job runner's table alone: nothing that finds an agent's
    /// terminal finds it (by its tree and handle, among them all, or by a process of it), so
    /// nothing built for an agent (Auto Approve, the typist, a stop of a project's agents, the
    /// screen's reader) reaches a job.
    #[test]
    fn a_jobs_terminal_is_found_by_nothing_that_finds_an_agents() {
        let mgr = PtyManager::new();
        let cfg = PtySpawnConfig {
            argv: vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()],
            cwd: PathBuf::from("/var/tmp"),
            cols: 80,
            rows: 24,
            env: BTreeMap::new(),
            env_strip: Vec::new(),
            allow_token_pool: false,
            init: None,
            supervise: None,
            run: 0,
            personal: false,
            inherit: Default::default(),
            job: None,
            gate: None,
        };
        let sess = mgr.job_spawn("j1", "t1".into(), &cfg, None).expect("the job's terminal starts");
        let found = (mgr.get("t1", &crate::job::job_handle("j1")).is_some(), mgr.all().len(), mgr.find_owner_for_pid(sess.pid));
        sess.terminate(Duration::from_millis(300));
        assert_eq!(found, (false, 0, None), "an agent's lookup found a job's terminal");
        assert!(mgr.job_get("j1").is_some(), "the job runner's own lookup didn't find it");
    }

    /// An inherited listener can ask for a job before the main loop
    /// starts. Even a reload already waiting behind it must let it start.
    #[test]
    fn a_job_queued_before_the_forker_serves_gets_its_answer() {
        const HANG_GUARD: Duration = Duration::from_secs(75);
        let mgr = Arc::new(PtyManager::new());
        mgr.fork_on_this_thread();
        let (done, answer) = mpsc::channel();
        let client = {
            let mgr = mgr.clone();
            std::thread::spawn(move || {
                let mut cmd = std::process::Command::new("/bin/sh");
                cmd.args(["-c", "exit 17"]);
                let result = mgr.spawn_job_command(cmd).and_then(|mut child| child.wait());
                done.send(result).unwrap();
            })
        };
        // Receive and put back the only request so we know it arrived
        // before the wake and before the first call to serve_spawns.
        let request = mgr.asked.lock().unwrap().recv_timeout(HANG_GUARD).unwrap();
        mgr.asks.send(request).unwrap();
        mgr.wake_forker();
        mgr.serve_spawns();
        assert_eq!(answer.recv_timeout(HANG_GUARD).unwrap().unwrap().code(), Some(17));
        client.join().unwrap();
    }

    /// A hand-over waits till each terminal the forking thread started for another thread is
    /// in that one's table (`wait_tabled`), and no longer. Forked and answered but not yet put
    /// there, a terminal was left out of the hand-over prepared meanwhile: closed with the
    /// exec, its run (an agent, a job) hung up.
    #[test]
    fn a_hand_over_waits_for_a_terminal_started_for_another_thread_to_be_in_its_table() {
        let mgr = Arc::new(PtyManager::new());
        mgr.fork_on_this_thread();
        let cfg = PtySpawnConfig {
            argv: vec!["/bin/sh".into(), "-c".into(), "exit 0".into()],
            cwd: PathBuf::from("/var/tmp"),
            cols: 80,
            rows: 24,
            env: BTreeMap::new(),
            env_strip: Vec::new(),
            allow_token_pool: false,
            init: None,
            supervise: None,
            run: 0,
            personal: false,
            inherit: Default::default(),
            job: None,
            gate: None,
        };
        let (got, has) = mpsc::channel();
        let (go, gone) = mpsc::channel::<()>();
        let asker = {
            let mgr = mgr.clone();
            std::thread::spawn(move || {
                // (Answered, and not yet tabled till it is told to.)
                let (_pty, untabled) = mgr.started_by_forker(&cfg).expect("forked by the forking thread");
                got.send(()).unwrap();
                let _ = gone.recv();
                drop(untabled);
            })
        };
        let by = std::time::Instant::now() + Duration::from_secs(10);
        while has.try_recv().is_err() {
            assert!(std::time::Instant::now() < by, "the asker was never answered");
            mgr.serve_spawns_within(Duration::from_millis(50));
        }
        assert!(!mgr.wait_tabled(Duration::from_millis(300)), "a terminal not yet in its table was let pass");
        go.send(()).unwrap();
        assert!(mgr.wait_tabled(Duration::from_secs(5)), "a terminal tabled was still waited for");
        asker.join().unwrap();
    }

    /// A terminal handed to the daemon's next build (an update in place) is there as it was:
    /// what was on its screen, what the program wrote while it was being handed over, and
    /// what it writes after, which reaches whoever listens. (Taken up with a blank screen and
    /// nobody listening, an agent's terminal in the app was empty and silent after an update,
    /// and the daemon read an agent waiting for an answer as doing nothing.)
    /// A program that asks its terminal where the cursor is, is told (it reads the answer
    /// as what is typed): what a shell does before it draws its prompt, and what a
    /// program does to learn what the terminal is. Nobody answered: brush drew its first
    /// prompt at the foot of the screen, having waited for an answer that never came.
    #[test]
    fn a_program_that_asks_its_terminal_where_the_cursor_is_is_told() {
        let mgr = PtyManager::new();
        let cfg = PtySpawnConfig {
            // (Two lines down and four along, then the question; the answer is read up to
            // its `R`, with the terminal's own echo of it off.)
            argv: vec!["/bin/sh".into(), "-c".into(), "stty -echo; printf 'a\\nb\\ncdef\\033[6n'; IFS= read -r -d R at; echo; echo \"told ${at#*[}\"; sleep 30".into()],
            cwd: PathBuf::from("/var/tmp"),
            cols: 100,
            rows: 30,
            env: BTreeMap::new(),
            env_strip: Vec::new(),
            allow_token_pool: false,
            init: None,
            supervise: None,
            run: 0,
            personal: false,
            inherit: Default::default(),
            job: None,
            gate: None,
        };
        let sess = mgr.spawn("t1".into(), "asks".into(), &cfg, None).expect("spawn pty");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !sess.plain_text(100).contains("told ") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let text = sess.plain_text(100);
        assert!(text.contains("told 3;5"), "the program wasn't told where its cursor is (row 3, column 5):\n{text}");
        sess.terminate(Duration::from_millis(300));
    }

    #[test]
    fn a_terminal_handed_over_keeps_its_screen_and_what_was_written_meanwhile() {
        let dir = super::scratch::TestDir::make("olo-pty-handoff-", "", usize::MAX, None);
        let mgr = PtyManager::new();
        let cfg = PtySpawnConfig {
            argv: vec!["/bin/sh".into(), "-c".into(), "echo shown-before; read a; echo meanwhile-$a; read b; echo after-$b; sleep 30".into()],
            cwd: PathBuf::from("/var/tmp"),
            cols: 100,
            rows: 30,
            env: BTreeMap::new(),
            env_strip: Vec::new(),
            allow_token_pool: false,
            init: None,
            supervise: None,
            run: 0,
            personal: false,
            inherit: Default::default(),
            job: None,
            gate: None,
        };
        let old = mgr.spawn("t1".into(), "w1".into(), &cfg, None).expect("spawn pty");
        let shows = |sess: &PtySession, text: &str| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !sess.plain_text(100).contains(text) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            sess.plain_text(100).contains(text)
        };
        assert!(shows(&old, "shown-before"));
        old.write_input_once("client", 7, Vec::new(), true, &[]).unwrap();

        let mut entries = mgr.prepare_all_handoffs(&dir);
        assert_eq!(entries.len(), 1);
        // (Asked of the build handing over, a write is refused: asked again of the next.)
        assert_eq!(old.write_input(b"x".to_vec()).map_err(|e| e.kind()), Err(io::ErrorKind::WouldBlock));
        // (Written by the program's own doing while it is handed over: nobody reads it yet.)
        unsafe { libc::write(entries[0].master_fd, b"1\n".as_ptr().cast(), 2) };
        std::thread::sleep(Duration::from_millis(300));
        assert!(!old.plain_text(100).contains("meanwhile-1"), "the build handing over went on reading");

        // (Its entry as a release before ARMADA-HOST-4 C wrote it (v2026.12.08.2), with no
        // `seq`, is read all the same: an update from that release takes its terminals up,
        // numbered from their start. Its clients attach again after any update: their
        // connections close as the daemon executes the next build.)
        let mut written = serde_json::to_value(&entries[0]).unwrap();
        written.as_object_mut().unwrap().remove("seq");
        assert_eq!(serde_json::from_value::<HandoffEntry>(written).expect("a release's entry, read").seq, 0);

        // The next build's side, in this process: the descriptor as it would be inherited.
        entries[0].master_fd = unsafe { libc::dup(entries[0].master_fd) };
        let (heard, hears) = mpsc::channel();
        let new = unsafe { PtySession::adopt(&entries[0], Some(heard), None) }.expect("adopt");
        assert!(new.plain_text(100).contains("shown-before"), "its screen was not kept:\n{}", new.plain_text(100));
        assert!(shows(&new, "meanwhile-1"), "what was written during the hand-over was lost:\n{}", new.plain_text(100));
        // (A client's numbered write, taken before the hand-over and sent again after it
        // because its answer was lost, is not written a second time; its next one is.)
        new.write_input_once("client", 7, b"again\n".to_vec(), true, &[]).unwrap();
        new.write_input_once("client", 8, b"2\n".to_vec(), true, &[]).unwrap();
        assert!(shows(&new, "after-2"), "a write sent again was written twice:\n{}", new.plain_text(100));
        let mut told = Vec::new();
        let mut first = None;
        while let Ok(PtyEvent::Output { seq, bytes, .. }) = hears.try_recv() {
            first.get_or_insert(seq);
            told.extend(bytes);
        }
        assert!(String::from_utf8_lossy(&told).contains("after-2"), "nobody was told what it wrote after");
        // (Its changes numbered on from the build before's: a client's copy following its
        // numbers sees no number twice.)
        assert_eq!(first, Some(entries[0].seq + 1), "the next build numbered its changes again from the start");

        new.terminate(Duration::from_millis(300));
    }

    /// `argv` as a terminal's program, 100 × 30, in /var/tmp.
    fn run_of(script: &str) -> PtySpawnConfig {
        PtySpawnConfig {
            argv: vec!["/bin/sh".into(), "-c".into(), script.into()],
            cwd: PathBuf::from("/var/tmp"),
            cols: 100,
            rows: 30,
            env: BTreeMap::new(),
            env_strip: Vec::new(),
            allow_token_pool: false,
            init: None,
            supervise: None,
            run: 0,
            personal: false,
            inherit: Default::default(),
            job: None,
            gate: None,
        }
    }

    #[test]
    fn preview_waits_for_complete_sequences_without_answering_or_cutting_them() {
        let script = "stty -echo; printf 'one \\033[3'; read a; printf '1mR\\033[0m \\347\\225'; read b; printf '\\214!'; read c";
        let (session, output) = preview_session(script);
        let mut state = olo_rex_vt::RenderState::new().unwrap();
        for suffix in [&b"\x1b[3"[..], b"\xe7\x95"] {
            through(&output, suffix);
            assert!(preview::read(&session.0, &mut state, &AtomicBool::new(true)).unwrap().is_none(), "published half a terminal write");
            session.0.write_input(b"\n".to_vec()).unwrap();
        }
        let end = through(&output, b"!");
        let screen = preview::read(&session.0, &mut state, &AtomicBool::new(true)).unwrap().unwrap();
        assert_eq!(screen.seq, end);
        let line = &screen.rows[0].cells;
        assert_eq!(line[4].codepoint, 'R' as u32);
        assert!(line[4].fg.is_some());
        assert_eq!(line[6].codepoint, '界' as u32);
        assert_eq!(line[6].wide, olo_rex_vt::CellWide::Wide);
        assert_eq!(line[7].wide, olo_rex_vt::CellWide::SpacerTail);
        assert_eq!(line[8].codepoint, '!' as u32);
        assert_eq!(session.0.human_input(), 0);
        assert_eq!(state.size(), (100, 30));
    }

    #[test]
    fn preview_blanks_concealed_text_and_drops_packed_cells() {
        let (session, output) = preview_session("printf 'A\\033[8mpáss界\\033[0mZ'; read hold");
        through(&output, b"Z");
        let screen = preview::read(&session.0, &mut olo_rex_vt::RenderState::new().unwrap(), &AtomicBool::new(true)).unwrap().unwrap();
        let row = &screen.rows[0];
        assert_eq!(row.cells[0].codepoint, 'A' as u32);
        assert_eq!(row.cells[7].codepoint, 'Z' as u32);
        assert!(row.cells[1..7].iter().all(|cell| cell.codepoint == 0 && cell.grapheme.is_empty()), "concealed text in preview");
        assert!(row.raw.cells.is_empty());
    }

    #[test]
    fn preview_coalesces_writes_but_still_wakes_a_slow_reader_when_the_lead_exits() {
        let (session, output) = preview_session("stty -echo; printf A; read a; printf B; read b; printf C; read c; printf D; read d; printf E; read e");
        let wakes = || session.0.term.lock().unwrap().wakes.load(Ordering::Relaxed);
        let advance = |suffix: &[u8]| {
            session.0.write_input(b"\n".to_vec()).unwrap();
            through(&output, suffix);
        };
        through(&output, b"A");
        assert_eq!(wakes(), 0);
        let mut watch = preview::Preview::subscribe(&session.0).unwrap();
        watch.capture(1, 0, 1, 38, 5).unwrap().unwrap();
        advance(b"B");
        advance(b"C");
        assert_eq!(wakes(), 1);
        drop(watch);
        advance(b"D");
        assert_eq!(wakes(), 1, "unsubscribed worker woke");
        let mut slow = preview::Preview::subscribe(&session.0).unwrap();
        slow.capture(2, 0, 2, 38, 5).unwrap().unwrap();
        advance(b"E");
        assert_eq!(wakes(), 2);
        session.0.write_input(b"\n".to_vec()).unwrap();
        assert!(matches!(output.recv_timeout(Duration::from_secs(15)).expect("PTY exit hang guard"), PtyEvent::Exited { .. }));
        assert_eq!(wakes(), 3, "a pending frame hid the exit wake");
    }

    struct Live(Arc<PtySession>);

    impl Drop for Live {
        fn drop(&mut self) {
            self.0.terminate(Duration::from_millis(300));
        }
    }

    fn preview_session(script: &str) -> (Live, mpsc::Receiver<PtyEvent>) {
        let (tx, events) = mpsc::channel();
        let mut cfg = run_of(script);
        cfg.cwd = std::env::temp_dir();
        (Live(PtyManager::new().spawn("site".into(), "lead".into(), &cfg, Some(tx)).unwrap()), events)
    }

    fn through(events: &mpsc::Receiver<PtyEvent>, suffix: &[u8]) -> u64 {
        let end = Instant::now() + Duration::from_secs(15);
        let mut seen = Vec::new();
        loop {
            let PtyEvent::Output { bytes, seq, .. } = events.recv_timeout(end.saturating_duration_since(Instant::now())).expect("preview output hang guard") else { panic!("unexpected PTY event") };
            seen.extend(bytes);
            if seen.ends_with(suffix) {
                return seq;
            }
        }
    }

    /// The screen of snapshot `shot`, as plain text.
    fn text_of(shot: &Snapshot) -> String {
        let (term, _) = olo_rex_vt::snapshot::SnapshotDecoder::decode_all(shot.bytes.clone(), false, None).expect("a snapshot that decodes");
        term.format(FormatKind::Plain, false, true).unwrap_or_default()
    }

    /// A snapshot asked while the screen is in the middle of a sequence (a program's write
    /// split between two reads: half a colour, half a character) comes when the sequence
    /// ends, numbered with the write that ended it, its screen the host's. One whose program
    /// ended in the middle of one is taken with the sequence cut. (Refused at once,
    /// "invalid value", an app showing that agent kept another's screen and wrote this one's
    /// output over it till a resize, request 56.)
    #[test]
    fn a_snapshot_asked_in_the_middle_of_a_sequence_comes_when_it_ends() {
        let mgr = PtyManager::new();
        let (heard, hears) = mpsc::channel();
        // (Each second half written once the test has asked, at a line it types.)
        let run = run_of("stty -echo; printf 'one \\033[3'; read a; printf '1mred\\033[0m '; sleep 0.2; printf '\\342\\224'; read b; printf '\\200 two'; sleep 30");
        let sess = mgr.spawn("t1".into(), "halves".into(), &run, Some(heard)).expect("spawn pty");
        let mut told = Vec::new();
        for (shows, ends_it, whole) in [("one", &b"1mred"[..], "one red"), ("red", &b"\x80 two"[..], "red ─ two")] {
            let end = Instant::now() + Duration::from_secs(10);
            while !(sess.plain_text(0).contains(shows) && sess.term.lock().unwrap().encode_snapshot().is_err()) {
                assert!(Instant::now() < end, "never in the middle of a sequence after {shows:?}");
                std::thread::sleep(Duration::from_millis(10));
            }
            let asking = {
                let sess = sess.clone();
                std::thread::spawn(move || sess.snapshot(SNAPSHOT_WAIT))
            };
            while !sess.wishing.load(Ordering::Acquire) {
                assert!(Instant::now() < end, "the snapshot was never asked");
                std::thread::sleep(Duration::from_millis(5));
            }
            sess.write_input(b"\n".to_vec()).unwrap();
            let shot = asking.join().unwrap().expect("a snapshot once the sequence ended");
            assert!(text_of(&shot).contains(whole), "its screen isn't the host's: {:?}", text_of(&shot));
            assert!(!text_of(&shot).contains("1m"), "the colour was drawn as text: {:?}", text_of(&shot));
            while let Ok(ev) = hears.try_recv() {
                if let PtyEvent::Output { seq, bytes, .. } = ev {
                    told.push((seq, bytes));
                }
            }
            let ended = told.iter().find(|(_, bytes)| bytes.windows(ends_it.len()).any(|w| w == ends_it)).map(|(seq, _)| *seq);
            assert_eq!(Some(shot.seq), ended, "the snapshot's number isn't the write that ended its sequence: {told:?}");
        }
        sess.terminate(Duration::from_millis(300));

        let gone = mgr.spawn("t1".into(), "gone".into(), &run_of("printf 'end \\033['"), None).expect("spawn pty");
        let end = Instant::now() + Duration::from_secs(10);
        while gone.is_alive() {
            assert!(Instant::now() < end, "never ended");
            std::thread::sleep(Duration::from_millis(10));
        }
        let shot = gone.snapshot(SNAPSHOT_WAIT).expect("an ended program's screen, its sequence cut");
        assert!(text_of(&shot).contains("end"), "{:?}", text_of(&shot));
    }

    // Only the thread handing this test's terminals over uses this clock.
    // Reader threads and other tests keep their own time.
    thread_local! {
        static READ_CLOCK: std::cell::RefCell<Option<ReadClock>> = const { std::cell::RefCell::new(None) };
    }

    struct ReadClock {
        finish: std::fs::File,
        output: mpsc::Receiver<PtyEvent>,
        guard: Instant,
        deadlines: Vec<Instant>,
    }

    /// At the first wait, let one terminal finish its escape sequence.
    /// Once the reader has drawn it, expire the wait for every terminal.
    pub(super) fn read_deadline(deadline: Instant) -> Instant {
        use std::io::Write as _;
        READ_CLOCK.with_borrow_mut(|clock| {
            let Some(clock) = clock else { return deadline };
            if clock.deadlines.is_empty() {
                clock.finish.write_all(b"\n").unwrap();
                let event = clock.output.recv_timeout(clock.guard.saturating_duration_since(Instant::now())).expect("the terminal never finished the erase");
                assert!(matches!(event, PtyEvent::Output { ref handle, ref bytes, .. } if handle == "ends" && bytes == b"K"), "{event:?}");
            }
            clock.deadlines.push(deadline);
            Instant::now()
        })
    }

    /// An update gives agents and jobs one deadline to finish a sequence.
    /// The next build gets a screen from each, including the ones cut short.
    #[test]
    fn every_terminal_is_handed_over_with_its_screen_within_one_bound() {
        const HANDOVER_HANG_GUARD: Duration = Duration::from_secs(75);
        let dir = super::scratch::TestDir::make("olo-pty-fleet-", "", usize::MAX, None);
        let mgr = PtyManager::new();
        let (tx, output) = mpsc::channel();
        let stuck: Vec<_> = (0..12)
            .map(|i| mgr.spawn("t1".into(), format!("stuck{i}"), &run_of(&format!("printf 'stuck-{i} \\033[2'; read hold")), Some(tx.clone())).expect("spawn pty"))
            .collect();
        let jobs: Vec<_> = (0..6)
            .map(|i| mgr.job_spawn(&format!("j{i}"), "t1".into(), &run_of(&format!("printf 'job-{i} \\033[2'; read hold")), Some(tx.clone())).expect("spawn a job's pty"))
            .collect();

        // One byte completes the erase and changes the screen in the same read.
        let go = dir.join("go");
        let fifo = std::ffi::CString::new(go.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: fifo is a terminated path in this test's directory.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let finish = std::fs::OpenOptions::new().read(true).write(true).open(go).unwrap();
        let mut cfg = run_of("printf 'ends\\nerase me\\033[2'; read go < go; printf K; read hold");
        cfg.cwd = dir.clone();
        let ends = mgr.spawn("t1".into(), "ends".into(), &cfg, Some(tx)).expect("spawn pty");

        let guard = Instant::now() + HANDOVER_HANG_GUARD;
        let mut seen = HashMap::<String, Vec<u8>>::new();
        while seen.values().filter(|bytes| bytes.ends_with(b"\x1b[2")).count() < 19 {
            let event = output.recv_timeout(guard.saturating_duration_since(Instant::now())).expect("never saw all 19 partial sequences");
            let PtyEvent::Output { handle, bytes, .. } = event else { panic!("unexpected terminal event: {event:?}") };
            seen.entry(handle).or_default().extend(bytes);
        }
        READ_CLOCK.set(Some(ReadClock { finish, output, guard, deadlines: Vec::new() }));
        let (entries, job_entries) = mgr.prepare_handoffs_with_jobs(&dir, true);
        let deadlines = READ_CLOCK.take().unwrap().deadlines;
        assert_eq!((entries.len(), job_entries.len()), (13, 6));
        assert_eq!(deadlines.len(), 19);
        assert!(deadlines.iter().all(|by| *by == deadlines[0]), "the handover gave terminals separate deadlines");
        for entry in entries.iter().chain(job_entries.iter().map(|j| &j.entry)) {
            let file = entry.screen.as_ref().unwrap_or_else(|| panic!("{} handed over with no screen", entry.handle));
            let (term, _) = olo_rex_vt::snapshot::SnapshotDecoder::decode_all(std::fs::read(file).unwrap(), false, None).unwrap();
            let text = term.format(FormatKind::Plain, false, true).unwrap_or_default();
            let shown = match crate::job::job_of(&entry.handle) {
                Some(job) => format!("job-{}", &job[1..]),
                None if entry.handle == "ends" => {
                    assert!(!text.contains("erase me"), "the handover cut the erase short: {text:?}");
                    "ends".to_owned()
                }
                None => format!("stuck-{}", &entry.handle[5..]),
            };
            assert!(text.contains(&shown), "{}'s screen: {text:?}", entry.handle);
            assert!(entry.seq >= 1, "{} handed over unnumbered", entry.handle);
        }
        for sess in stuck.iter().chain(&jobs).chain([&ends]) {
            sess.terminate(Duration::from_millis(300));
        }
    }

    /// Where a test holds a terminal's reader as it has read its program's end
    /// ([`reader_at_end`]): the terminal's handle, whether its reader came there, whether it
    /// was let go, and whether it then waited for the hand-over to end.
    struct AtEnd {
        handle: Option<String>,
        reached: bool,
        let_go: bool,
        waits: bool,
    }

    // (The standard library's: a static's lock, made at compile time.)
    static AT_END: std::sync::Mutex<AtEnd> = std::sync::Mutex::new(AtEnd { handle: None, reached: false, let_go: false, waits: false });
    static AT_END_MOVED: std::sync::Condvar = std::sync::Condvar::new();

    /// The first reader of the terminal a test names in [`AT_END`] held there till let go.
    pub(super) fn reader_at_end(handle: &str) {
        let mut st = AT_END.lock().unwrap_or_else(|e| e.into_inner());
        if st.handle.as_deref() != Some(handle) || st.reached {
            return;
        }
        st.reached = true;
        AT_END_MOVED.notify_all();
        while !st.let_go {
            st = AT_END_MOVED.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// The reader of that terminal waiting, at its end, for the hand-over to end.
    pub(super) fn reader_waits_at_end(handle: &str) {
        let mut st = AT_END.lock().unwrap_or_else(|e| e.into_inner());
        if st.handle.as_deref() == Some(handle) {
            st.waits = true;
            AT_END_MOVED.notify_all();
        }
    }

    /// A run's end is told once, by the build that has it, with its program's own code: one
    /// handed over running that ends before the exec is the next build's to wait for (the
    /// build handing over waits for none of it), and so is one whose end its reader read just
    /// before the hand-over, while it looked for its program's end; one that had ended before,
    /// its end not yet told, is handed over ended, with its code; one whose end was told
    /// isn't handed over, and one looked at that told nothing is. (Before: the second was
    /// waited for by the build handing over, and the next build had no code for it, -1; the
    /// third wasn't handed over, and the next build said it "lost its terminal across daemon
    /// restart", -1.)
    #[test]
    fn a_runs_end_across_a_hand_over_is_told_once_with_its_own_code() {
        let dir = super::scratch::TestDir::make("olo-pty-ends-", "", usize::MAX, None);
        let cfg = |script: String| PtySpawnConfig {
            argv: vec!["/bin/sh".into(), "-c".into(), script],
            cwd: PathBuf::from("/var/tmp"),
            cols: 80,
            rows: 24,
            env: BTreeMap::new(),
            env_strip: Vec::new(),
            allow_token_pool: false,
            init: None,
            supervise: None,
            run: 0,
            personal: false,
            inherit: Default::default(),
            job: None,
            gate: None,
        };
        let within = |what: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !what() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            what()
        };
        let mgr = PtyManager::new();
        let go = dir.join("go");
        let running = mgr.spawn("t1".into(), "running".into(), &cfg(format!("while [ ! -e {} ]; do sleep 0.02; done; exit 5", go.display())), None).expect("spawn pty");
        let ended = mgr.spawn("t1".into(), "ended".into(), &cfg("exit 6".into()), None).expect("spawn pty");
        let told = mgr.spawn("t1".into(), "told".into(), &cfg("exit 7".into()), None).expect("spawn pty");
        let looked = mgr.spawn("t1".into(), "looked".into(), &cfg("exit 9".into()), None).expect("spawn pty");
        // (Its reader held as it has read its program's end, before it looks for it.)
        *AT_END.lock().unwrap() = AtEnd { handle: Some("window".into()), reached: false, let_go: false, waits: false };
        let window = mgr.spawn("t1".into(), "window".into(), &cfg("exit 8".into()), None).expect("spawn pty");
        assert!(within(&|| !ended.is_alive() && !told.is_alive() && !looked.is_alive() && AT_END.lock().unwrap().reached), "the four didn't end");
        assert!(told.claim_end(false) && told.claim_end(true), "an end not told yet couldn't be looked at, or claimed");
        assert!(looked.claim_end(false), "an end not told yet couldn't be looked at");
        let mut entries = mgr.prepare_all_handoffs(&dir);
        entries.sort_by(|a, b| a.handle.cmp(&b.handle));
        assert_eq!(entries.iter().map(|e| (e.handle.as_str(), e.ended.map(|end| end.code))).collect::<Vec<_>>(), [("ended", Some(6)), ("looked", Some(9)), ("running", None), ("window", None)]);
        // (The one running ends now, as the exec is about to come; the reader held at its end
        // goes on, and finds its program's end.)
        std::fs::write(&go, "").unwrap();
        AT_END.lock().unwrap().let_go = true;
        AT_END_MOVED.notify_all();
        let pid = running.pid as libc::pid_t;
        assert!(within(&|| crate::pty::ended_unwaited(pid, false).is_some()), "the build handing over waited for a run it handed over running, or it didn't end");
        let window_pid = window.pid as libc::pid_t;
        assert!(within(&|| AT_END.lock().unwrap().waits || crate::pty::ended_unwaited(window_pid, false).is_none()), "its reader neither waited nor went on");
        assert!(crate::pty::ended_unwaited(window_pid, false).is_some(), "the build handing over waited for a run whose end its reader had read just before the hand-over");

        // The next build's side, in this process: the descriptors as it would inherit them.
        for entry in &mut entries {
            // SAFETY: a copy of a descriptor this test holds, given to the session that takes it.
            entry.master_fd = unsafe { libc::dup(entry.master_fd) };
        }
        let next = PtyManager::new();
        // SAFETY: the copies made above, owned by nothing else.
        assert_eq!(unsafe { next.adopt_all(&entries, None) }, 4);
        let of = |handle: &str| next.get("t1", handle).unwrap();
        assert_eq!((of("ended").is_alive(), of("ended").exit_code()), (false, Some(6)));
        assert!(within(&|| !of("running").is_alive() && !of("window").is_alive()), "the next build didn't see their end");
        assert_eq!((of("running").exit_code(), of("window").exit_code()), (Some(5), Some(8)));
        for pid in [pid, window_pid] {
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists(), "{pid} was left a zombie");
        }
    }

    /// A terminal takes none of the daemon's descriptors but its own: with no supervisor,
    /// whatever the daemon had at the supervisor's number, and everything after it, went in
    /// (while the daemon hands itself over, every terminal's and socket's is open across exec).
    #[test]
    fn a_terminal_takes_none_of_the_daemons_descriptors() {
        use std::os::fd::AsRawFd as _;
        let held = std::fs::File::open("/dev/null").unwrap();
        // SAFETY: a copy of a descriptor of ours at the first free number from 300, open
        // across exec as F_DUPFD makes it.
        let fd = unsafe { libc::fcntl(held.as_raw_fd(), libc::F_DUPFD, 300) };
        assert!(fd >= 300);
        let cfg = PtySpawnConfig {
            argv: vec!["/bin/sh".into(), "-c".into(), "for f in /proc/self/fd/*; do echo \"fd:${f##*/}\"; done; echo listed; sleep 30".into()],
            cwd: PathBuf::from("/var/tmp"),
            cols: 120,
            rows: 40,
            env: BTreeMap::new(),
            env_strip: Vec::new(),
            allow_token_pool: false,
            init: None,
            supervise: None,
            run: 0,
            personal: false,
            inherit: Default::default(),
            job: None,
            gate: None,
        };
        let sess = PtyManager::new().spawn("t1".into(), "fds".into(), &cfg, None).expect("spawn pty");
        // SAFETY: the copy made above, ours to close (the terminal has started).
        unsafe { libc::close(fd) };
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut text = String::new();
        while Instant::now() < deadline && !text.contains("listed") {
            std::thread::sleep(Duration::from_millis(50));
            text = sess.plain_text(40);
        }
        sess.terminate(Duration::from_millis(300));
        assert!(text.contains("listed"), "the terminal didn't start:\n{text}");
        assert!(!text.lines().any(|l| l.trim() == format!("fd:{fd}")), "the terminal had the daemon's descriptor {fd}:\n{text}");
    }
}
