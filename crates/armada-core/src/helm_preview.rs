//! One preview connection per host. The socket worker handles watch changes
//! and receipts before asking for the next frame. Only that worker captures
//! and encodes cells. It can park indefinitely when no screen needs work.

use crate::ArmadaEngine;
use olo_armada_proto::helm_preview::{FRAME_LIMIT, Frame, MAX_TILES, Reply, Request, Tile};
use olo_armada_proto::{CallerContext, Principal};
use olo_armada_pty::{PtySession, session::preview::Preview};
use std::collections::VecDeque;
use std::io::{self, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_millis(250);
const SECOND: Duration = Duration::from_secs(1);
const PER_SECOND: usize = 64 * 1024;

pub enum Next {
    Send(Vec<u8>),
    Sleep(Option<Instant>),
}

pub struct Stream {
    engine: Arc<ArmadaEngine>,
    caller: CallerContext,
    watch: u64,
    slots: Vec<Slot>,
    turn: usize,
    revision: u64,
    sent: VecDeque<Sent>,
    #[cfg(test)]
    captures: usize,
}

// Keep the last second's charges across watch replacements. Scrolling
// out and back must not buy another burst or starve a waiting tile.
struct Sent {
    at: Instant,
    pty: String,
    bytes: usize,
}

struct Slot {
    tile: Tile,
    source: Option<Preview>,
    reported: bool,
    dense_at: Option<Instant>,
    last: Option<Frame>,
    pending: bool,
    pieces: VecDeque<Vec<u8>>,
}

impl Slot {
    fn clear(&mut self) {
        self.source = None;
        self.last = None;
        self.pieces.clear();
        self.pending = false;
    }

    fn unavailable(&mut self, watch: u64, tile: u16) -> Next {
        self.clear();
        self.reported = true;
        Next::Send(Reply::Unavailable { watch, tile }.encode().expect("fixed-size preview notice"))
    }
}

fn current(engine: &ArmadaEngine, caller: &CallerContext, tile: &Tile) -> Option<Arc<PtySession>> {
    if caller.principal != Principal::Operator || caller.user.is_none() {
        return None;
    }
    let ep = engine.endpoints.of_principal(&tile.lead_id, tile.run)?;
    if ep.tree_id != tile.tree_id {
        return None;
    }
    let tree = engine.db.get_tree(&tile.tree_id).ok()?;
    // Most projects name their lead. Read that record alone on the hot
    // path. An implicit lead needs the same uniqueness check as tree_owner.
    let agents =
        if tree.owner_role_handle.as_deref() == Some(&ep.handle) { vec![engine.db.get_agent(&tile.tree_id, &ep.handle).ok()?] } else { engine.db.list_stored_agents(Some(&tile.tree_id)).ok()? };
    let lead = crate::engine::access::lead_of(&tree, &agents)?;
    if lead.agent_id != tile.lead_id || lead.manifest.handle != ep.handle {
        return None;
    }
    let pty = engine.ptys.get(&tile.tree_id, &ep.handle)?;
    (pty.is_alive() && pty.run == tile.run && pty.pty_id == tile.pty_id && !pty.personal && pty.job.is_none()).then_some(pty)
}

impl Stream {
    /// Use the identity stamped by the authenticated listener. Never take
    /// the principal or account from a watch request.
    pub fn new(engine: Arc<ArmadaEngine>, caller: CallerContext) -> Self {
        Self {
            engine,
            caller,
            watch: 0,
            slots: Vec::new(),
            turn: 0,
            revision: 0,
            sent: VecDeque::new(),
            #[cfg(test)]
            captures: 0,
        }
    }

    /// A returned watch receipt is a barrier. No frame from an earlier
    /// watch can follow it, even if the old frame was never acknowledged.
    pub fn command(&mut self, request: Request) -> Result<Option<Reply>, &'static str> {
        match request {
            Request::Watch { watch, tiles } => {
                if watch <= self.watch || tiles.len() > MAX_TILES || tiles.iter().enumerate().any(|(i, t)| !t.valid() || tiles[..i].contains(t)) {
                    return Err("invalid preview watch");
                }
                self.watch = watch;
                let mut old = std::mem::take(&mut self.slots);
                old.retain(|slot| tiles.contains(&slot.tile));
                for tile in tiles {
                    let source = current(&self.engine, &self.caller, &tile).and_then(|pty| {
                        if let Some(source) = old.iter_mut().find(|s| s.tile == tile).and_then(|s| s.source.take()) {
                            source.refresh();
                            Some(source)
                        } else {
                            Preview::subscribe(&pty).ok()
                        }
                    });
                    self.slots.push(Slot { tile, source, last: None, pending: false, reported: false, dense_at: None, pieces: VecDeque::new() });
                }
                Ok(Some(Reply::Watching { watch }))
            }
            Request::Consumed { watch, tile, revision, applied } => {
                if watch == self.watch
                    && let Some(slot) = self.slots.get_mut(tile as usize)
                    && slot.pending
                    && slot.last.as_ref().is_some_and(|f| f.revision == revision)
                {
                    slot.pending = false;
                    if !applied {
                        slot.last = None;
                        if let Some(source) = &slot.source {
                            source.refresh();
                        }
                    }
                }
                Ok(None)
            }
        }
    }

    /// The listener calls this on account, permission and lead changes,
    /// including when the terminal is quiet or waiting for a receipt.
    pub fn recheck(&mut self, caller: &CallerContext) {
        if caller.user != self.caller.user || caller.principal != self.caller.principal {
            self.caller = CallerContext::default();
        }
        for slot in &mut self.slots {
            if slot.source.is_some() && current(&self.engine, &self.caller, &slot.tile).is_none() {
                slot.clear();
            }
        }
    }

    /// Poll on the subscribing thread. Stop after one frame to let
    /// commands through. Sleep until a change, a receipt or the single
    /// earliest deadline. No timer runs for a clean or unconsumed tile.
    pub fn poll(&mut self, now: Instant) -> Next {
        self.poll_while(now, || true)
    }

    fn poll_while(&mut self, now: Instant, allowed: impl Fn() -> bool) -> Next {
        while self.sent.front().is_some_and(|s| s.at + SECOND <= now) {
            self.sent.pop_front();
        }
        // Reserve space before capture. Even a frame that just fits must
        // go out without queueing terminal contents behind another tile.
        let mut used = self.sent.iter().map(|s| s.bytes).sum::<usize>();
        let mut room = now;
        for charge in &self.sent {
            if used + FRAME_LIMIT <= PER_SECOND {
                break;
            }
            room = charge.at + SECOND;
            used -= charge.bytes;
        }
        let mut wake = None;
        for _ in 0..self.slots.len() {
            let i = self.turn % self.slots.len();
            self.turn = i + 1;
            let tile = i as u16;
            let slot = &mut self.slots[i];
            if slot.reported {
                continue;
            }
            let Some(source) = &mut slot.source else { return slot.unavailable(self.watch, tile) };
            if !source.dirty() && slot.pieces.is_empty() {
                continue;
            }
            if !source.alive() {
                return slot.unavailable(self.watch, tile);
            }
            if slot.pending {
                continue;
            }
            let last = self.sent.iter().rev().find(|s| s.pty == slot.tile.pty_id);
            let due = if slot.pieces.is_empty() {
                let last_attempt = last.map(|s| s.at).max(slot.dense_at);
                last_attempt.map_or(room, |at| room.max(at + INTERVAL))
            } else {
                room
            };
            if due > now {
                wake = Some(wake.map_or(due, |w: Instant| w.min(due)));
                continue;
            }
            // Rotate after each piece. Check access again on every turn,
            // including when a quiet terminal has bytes left to send.
            if slot.pieces.is_empty() {
                if current(&self.engine, &self.caller, &slot.tile).is_none() || !allowed() {
                    return slot.unavailable(self.watch, tile);
                }
                #[cfg(test)]
                {
                    self.captures += 1;
                }
                let full = match source.capture(self.watch, tile, self.revision + 1, slot.tile.max_cols, slot.tile.max_rows) {
                    Ok(None) => continue,
                    Ok(Some(full)) => full,
                    Err(_) => return slot.unavailable(self.watch, tile),
                };
                let full = if slot.tile.whole() { (full.complete() && full.fits_memory()).then_some(full) } else { full.bounded() };
                let transfer = if let Some(full) = full {
                    let Some(delta) = full.changes(slot.last.as_ref()) else { continue };
                    delta.packets().map(|pieces| (full, pieces))
                } else {
                    None
                };
                let Some((full, pieces)) = transfer else {
                    if !slot.tile.whole() {
                        return slot.unavailable(self.watch, tile);
                    }
                    // Clear the last image once. Only new PTY output or a
                    // resize wakes us to try another full screen.
                    slot.last = None;
                    if slot.dense_at.replace(now).is_some() {
                        continue;
                    }
                    let bytes = Reply::TooDense { watch: self.watch, tile }.encode().expect("fixed-size preview notice");
                    self.sent.push_back(Sent { at: now, pty: slot.tile.pty_id.clone(), bytes: bytes.len() });
                    return Next::Send(bytes);
                };
                slot.dense_at = None;
                slot.pieces = pieces;
                slot.last = Some(full);
                self.revision += 1;
            }
            if current(&self.engine, &self.caller, &slot.tile).is_none() || !allowed() {
                return slot.unavailable(self.watch, tile);
            }
            let bytes = slot.pieces.pop_front().expect("at least one packet per frame");
            self.sent.push_back(Sent { at: now, pty: slot.tile.pty_id.clone(), bytes: bytes.len() });
            slot.pending = slot.pieces.is_empty();
            return Next::Send(bytes);
        }
        Next::Sleep(wake)
    }
}

/// Held by the host's lead and access watcher. Never send PTY bytes through
/// that watcher. The terminal wakes its worker directly on output and exit.
#[derive(Clone)]
pub struct PreviewWake(Arc<Wake>);

struct Wake {
    worker: thread::Thread,
    changed: AtomicBool,
    revoked: AtomicBool,
    closed: AtomicBool,
}

impl PreviewWake {
    /// Coalesce notifications, then read the authoritative lead and run.
    pub fn changed(&self) {
        if !self.0.changed.swap(true, Ordering::Release) {
            self.0.worker.unpark();
        }
    }

    /// Revocation lasts for the connection, including later watch requests.
    pub fn revoke(&self) {
        self.0.revoked.store(true, Ordering::Release);
        self.changed();
    }
}

// Both directions have to close, including on a malformed command, a
// blocked write, or an early return while the reader is waiting for a line.
struct Close<'a>(&'a UnixStream, &'a Wake);

impl Drop for Close<'_> {
    fn drop(&mut self) {
        if !self.1.closed.swap(true, Ordering::AcqRel) {
            let _ = self.0.shutdown(Shutdown::Both);
            self.1.worker.unpark();
        }
    }
}

impl ArmadaEngine {
    /// Serve a dedicated preview socket after the listener has read the
    /// header and stamped the caller. Register before the first lookup.
    /// Dropping the returned guard must remove the notification hook.
    pub fn serve_helm_preview<G>(self: &Arc<Self>, caller: CallerContext, mut reader: BufReader<UnixStream>, mut listen: impl FnMut(PreviewWake) -> io::Result<G>) -> io::Result<()> {
        if caller.principal != Principal::Operator || caller.user.as_ref().is_none_or(|user| !olo_armada_proto::presence::presents(&user.handle)) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let out = reader.get_ref().try_clone()?;
        // A deadline for the initial header must not expire an idle watch.
        out.set_read_timeout(None)?;
        out.set_write_timeout(Some(Duration::from_secs(30)))?;
        let mut writer = &out;
        let wake = Arc::new(Wake { worker: thread::current(), changed: AtomicBool::new(false), revoked: AtomicBool::new(false), closed: AtomicBool::new(false) });
        let mut stream = Stream::new(self.clone(), caller.clone());
        let mut guard = None;
        let (tx, rx) = mpsc::sync_channel(2 * MAX_TILES);
        thread::scope(|scope| {
            // Shut down the socket before scope joins the blocking reader.
            let _close = Close(&out, &wake);
            thread::Builder::new().name("helm-preview-reader".into()).spawn_scoped(scope, || {
                let _close = Close(&out, &wake);
                let access = PreviewWake(wake.clone());
                while let Some(line) = crate::endpoints::read_line_bounded(&mut reader, 64 * 1024) {
                    let Ok(request) = serde_json::from_slice::<Request>(&line) else { break };
                    if tx.try_send(request).is_err() {
                        break;
                    }
                    wake.worker.unpark();
                }
                // The operator grant lasts only as long as this authenticated stream.
                access.revoke();
            })?;
            while !wake.closed.load(Ordering::Acquire) {
                if wake.changed.swap(false, Ordering::AcqRel) {
                    if wake.revoked.load(Ordering::Acquire) {
                        stream.recheck(&CallerContext::default());
                    } else {
                        stream.recheck(&caller);
                    }
                }
                if let Ok(request) = rx.try_recv() {
                    if let Request::Watch { tiles, .. } = &request {
                        if tiles.is_empty() {
                            guard = None;
                        } else if guard.is_none() {
                            guard = Some(listen(PreviewWake(wake.clone()))?);
                        }
                    }
                    if let Some(reply) = stream.command(request).map_err(io::Error::other)? {
                        writer.write_all(&reply.encode().expect("fixed-size watch receipt"))?;
                    }
                    continue;
                }
                // Access can end during capture, before the next wake.
                match stream.poll_while(Instant::now(), || !wake.revoked.load(Ordering::Acquire)) {
                    Next::Send(bytes) => writer.write_all(&bytes)?,
                    Next::Sleep(Some(at)) => thread::park_timeout(at.saturating_duration_since(Instant::now())),
                    Next::Sleep(None) => thread::park(),
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::tests::{TestDir, short_test_dir};
    use olo_armada_proto::{AgentManifest, AuthLevel, CliKind, TreeManifest, UserIdentity};
    use olo_armada_pty::{PtyEvent, PtySpawnConfig};

    fn host() -> (Arc<ArmadaEngine>, TestDir) {
        let dir = short_test_dir("preview");
        let run = dir.join("run");
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700).create(&run).unwrap();
        (ArmadaEngine::open_in(dir.join("state"), dir.join("d.sock"), dir.join("home"), "sam".into(), run).unwrap(), dir)
    }

    fn person() -> CallerContext {
        CallerContext { user: Some(UserIdentity { handle: "sam".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 1 } }), ..CallerContext::operator() }
    }

    struct Lead {
        tile: Tile,
        pty: Arc<PtySession>,
        output: mpsc::Receiver<PtyEvent>,
    }

    impl Drop for Lead {
        fn drop(&mut self) {
            self.pty.terminate(Duration::from_millis(300));
        }
    }

    impl Lead {
        fn start(eng: &Arc<ArmadaEngine>, tree: &str) -> Self {
            let cwd = std::env::temp_dir();
            eng.db
                .upsert_tree(&TreeManifest { tree_id: tree.into(), name: tree.into(), root_cwd: cwd.to_string_lossy().into(), owner_role_handle: Some("lead".into()), ..Default::default() })
                .unwrap();
            let a = eng.db.insert_agent(&AgentManifest::minimal(tree, "lead", CliKind::Codex, cwd.to_string_lossy())).unwrap();
            let ep = eng.endpoints.open(eng, tree, "lead", &a.agent_id, false).unwrap();
            let (tx, output) = mpsc::channel();
            let script = "stty -echo; printf 'fixed\\r\\nready!'; while IFS= read -r line; do printf '\\r\\033[2K%s!' \"$line\"; done";
            let cfg = PtySpawnConfig {
                argv: vec!["/bin/sh".into(), "-c".into(), script.into()],
                cwd,
                cols: 100,
                rows: 30,
                env: Default::default(),
                env_strip: Vec::new(),
                allow_token_pool: false,
                init: None,
                supervise: None,
                run: ep.spawn,
                personal: false,
                inherit: Default::default(),
                job: None,
                gate: None,
            };
            let pty = eng.ptys.spawn(tree.into(), "lead".into(), &cfg, Some(tx)).unwrap();
            let tile = Tile { tree_id: tree.into(), lead_id: a.agent_id, run: ep.spawn, pty_id: pty.pty_id.clone(), max_cols: 38, max_rows: 5 };
            let lead = Self { tile, pty, output };
            lead.output();
            lead
        }

        fn write(&self, line: &str) -> u64 {
            self.pty.write_input(format!("{line}\n").into_bytes()).unwrap();
            self.output()
        }

        fn output(&self) -> u64 {
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                let PtyEvent::Output { bytes, seq, .. } = self.output.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap() else { panic!("lead stopped") };
                if bytes.ends_with(b"!") {
                    return seq;
                }
            }
        }
    }

    fn watch(stream: &mut Stream, watch: u64, tiles: &[&Lead]) {
        let reply = stream.command(Request::Watch { watch, tiles: tiles.iter().map(|lead| lead.tile.clone()).collect() }).unwrap();
        assert!(matches!(reply,Some(Reply::Watching{watch:w}) if w==watch));
    }

    fn frame(stream: &mut Stream, now: Instant) -> Frame {
        let Next::Send(bytes) = stream.poll(now) else { panic!("no preview") };
        let Reply::Frame(frame) = serde_json::from_slice(&bytes).unwrap() else { panic!("access denied") };
        frame
    }

    fn receipt(stream: &mut Stream, f: &Frame, applied: bool) {
        stream.command(Request::Consumed { watch: f.watch, tile: f.tile, revision: f.revision, applied }).unwrap();
    }

    #[test]
    fn a_busy_grid_reaches_both_corners_without_resizing_the_pty() {
        let (engine, _dir) = host();
        let mut busy = Lead::start(&engine, "one");
        use olo_armada_proto::helm_preview::{Decoder, WHOLE};
        (busy.tile.max_cols, busy.tile.max_rows) = WHOLE;
        for y in 1..=30 {
            busy.write(&format!("\x1b[{y};1H{y:02} {}\x1b[30;1H", "word ".repeat(19)));
        }
        busy.write("\x1b[30;1Hlast\x1b[30;100H");
        let mut stream = Stream::new(engine.clone(), person());
        watch(&mut stream, 1, &[&busy]);
        let mut decoder = Decoder::default();
        let now = Instant::now();
        let mut sent = 0;
        let screen = loop {
            let Next::Send(bytes) = stream.poll(now) else { panic!("missing frame") };
            assert!(bytes.len() <= FRAME_LIMIT);
            sent += bytes.len();
            if let Some(Reply::Frame(f)) = decoder.accept(serde_json::from_slice(&bytes).unwrap()).unwrap() {
                break f;
            }
        };
        let plain = serde_json::to_vec(&screen).unwrap().len();
        eprintln!("100x30 busy preview {sent} bytes on the wire, {plain} bytes as JSON");
        assert!(sent < FRAME_LIMIT && plain > FRAME_LIMIT);
        assert_eq!((screen.top, screen.cols, screen.rows), (0, 100, 30));
        assert!(screen.changed[0].runs[0].text.starts_with("01"));
        assert!(screen.changed[29].runs.iter().any(|r| r.x + r.width == 100 && r.text.ends_with('!')));
        receipt(&mut stream, &screen, true);
        busy.write("\x1b[1;1Hstart\x1b[30;99Hz");
        let patch = frame(&mut stream, now + INTERVAL);
        let mut received = Some(screen);
        assert!(patch.apply(&mut received, &busy.tile));
        let updated = received.unwrap();
        assert!(updated.changed[0].runs[0].text.starts_with("start"));
        assert!(updated.changed[29].runs.last().unwrap().text.ends_with("z!"));
        receipt(&mut stream, &updated, true);
        busy.write(&format!("\x1b[1;1H{}", "w".repeat(101)));
        let normal = frame(&mut stream, now + 2 * INTERVAL);
        let layout = normal.layout.as_ref().unwrap();
        assert!(!layout.alternate && layout.wrapped.contains(&(0, 100)));
        assert_eq!(layout.cursor, Some((2, 1)));
        receipt(&mut stream, &normal, true);
        busy.write("\x1b[?1049h");
        let fixed = frame(&mut stream, now + 3 * INTERVAL);
        assert!(fixed.layout.as_ref().unwrap().alternate);
        busy.write("\x1b[?1049l");
        // A v1 viewer still receives a live frame in a single line.
        (busy.tile.max_cols, busy.tile.max_rows) = olo_armada_proto::helm_preview::LEGACY;
        watch(&mut stream, 2, &[&busy]);
        assert!(!frame(&mut stream, now + SECOND).complete());
        assert_eq!(busy.pty.input_screen().unwrap().cols, 100);
    }

    #[test]
    fn a_dense_preview_recovers_on_the_next_change_without_another_watch() {
        let (engine, _dir) = host();
        let mut lead = Lead::start(&engine, "one");
        (lead.tile.max_cols, lead.tile.max_rows) = olo_armada_proto::helm_preview::WHOLE;
        let mut stream = Stream::new(engine, person());
        let now = Instant::now();
        watch(&mut stream, 1, &[&lead]);
        let initial = frame(&mut stream, now);
        receipt(&mut stream, &initial, true);
        lead.pty.resize(300, 180, 8, 16).unwrap();
        assert!(matches!(lead.output.recv_timeout(Duration::from_secs(10)), Ok(PtyEvent::Resized { cols: 300, rows: 180, .. })));
        for y in 1..=160 {
            lead.write(&format!("\x1b[{y};1H{}\x1b[180;1H", "é".repeat(299)));
        }
        let Next::Send(bytes) = stream.poll(now + INTERVAL) else { panic!("missing notice") };
        assert!(matches!(serde_json::from_slice(&bytes).unwrap(), Reply::TooDense { watch: 1, tile: 0 }));
        assert!(matches!(stream.poll(now + SECOND), Next::Sleep(None)));
        lead.write("more");
        assert!(matches!(stream.poll(now + SECOND), Next::Sleep(None)));
        lead.write("\x1b[2J\x1b[Hback");
        assert!(matches!(stream.poll(now + SECOND), Next::Sleep(Some(_))));
        let fresh = frame(&mut stream, now + SECOND + INTERVAL);
        assert!(fresh.complete() && fresh.frame_base.is_none());
        assert!(fresh.changed[0].runs[0].text.starts_with("back"));
    }

    #[test]
    fn multipart_preview_yields_to_quiet_tiles_and_stops_on_revocation() {
        let (engine, _dir) = host();
        let mut busy = Lead::start(&engine, "one");
        let quiet = Lead::start(&engine, "two");
        (busy.tile.max_cols, busy.tile.max_rows) = olo_armada_proto::helm_preview::WHOLE;
        let mut seed = 3_u32;
        for y in 1..=30 {
            let mut row = format!("\x1b[{y};1H");
            for _ in 0..48 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                row.push_str(&format!("\x1b[38;2;{};{};{}mx ", seed >> 24, seed >> 16 & 255, seed >> 8 & 255));
            }
            row.push_str("\x1b[30;1H");
            busy.write(&row);
        }
        let mut stream = Stream::new(engine.clone(), person());
        let now = Instant::now();
        watch(&mut stream, 1, &[&busy, &quiet]);
        let next = |stream: &mut Stream| {
            let Next::Send(bytes) = stream.poll(now) else { panic!("missing part") };
            assert!(bytes.len() <= FRAME_LIMIT);
            serde_json::from_slice::<Reply>(&bytes).unwrap()
        };
        let mut decoder = olo_armada_proto::helm_preview::Decoder::default();
        assert!(decoder.accept(next(&mut stream)).unwrap().is_none());
        assert_eq!(frame(&mut stream, now).tile, 1);
        let received = loop {
            if let Some(Reply::Frame(f)) = decoder.accept(next(&mut stream)).unwrap() {
                break f;
            }
        };
        assert!(received.complete() && received.changed[0].runs.len() >= 48);
        receipt(&mut stream, &received, false);
        let Next::Send(first) = stream.poll(now + INTERVAL) else { panic!("missing replacement") };
        assert!(decoder.accept(serde_json::from_slice(&first).unwrap()).unwrap().is_none());
        engine.endpoints.retire_run("one", "lead", busy.tile.run);
        let Next::Send(notice) = stream.poll(now + SECOND) else { panic!("missing revocation") };
        assert!(matches!(decoder.accept(serde_json::from_slice(&notice).unwrap()), Ok(Some(Reply::Unavailable { tile: 0, .. }))));
        assert!(matches!(stream.poll(now + SECOND), Next::Sleep(None)));
    }

    #[test]
    fn a_slow_reader_gets_only_the_latest_change_and_can_request_a_full_preview() {
        let (engine, _dir) = host();
        let busy = Lead::start(&engine, "one");
        let quiet = Lead::start(&engine, "two");
        let mut stream = Stream::new(engine.clone(), person());
        let now = Instant::now();
        watch(&mut stream, 1, &[&busy, &quiet]);
        let first = frame(&mut stream, now);
        let second = frame(&mut stream, now);
        assert_eq!((first.tile, second.tile), (0, 1));
        receipt(&mut stream, &second, true);
        for line in ["a", "b", "c"] {
            busy.write(line);
            assert!(matches!(stream.poll(now), Next::Sleep(None)), "sent before consumption");
        }
        let latest = busy.write("latest");
        receipt(&mut stream, &first, true);
        assert!(matches!(stream.poll(now),Next::Sleep(Some(deadline)) if deadline==now+INTERVAL));
        let delta = frame(&mut stream, now + INTERVAL);
        assert_eq!((delta.tile, delta.seq, delta.frame_base, delta.changed.len()), (0, latest, Some(first.revision), 1));
        assert!(delta.changed[0].runs[0].text == "latest!");
        let mut received = None;
        assert!(!delta.clone().apply(&mut received, &busy.tile));
        assert!(first.apply(&mut received, &busy.tile));
        assert!(delta.clone().apply(&mut received, &busy.tile));
        assert!(received.unwrap().changed[1].runs[0].text == "latest!");
        receipt(&mut stream, &delta, false);
        let full = frame(&mut stream, now + 2 * INTERVAL);
        assert!(full.frame_base.is_none() && full.changed.len() == 5);
        receipt(&mut stream, &full, true);
        busy.write("latest");
        assert!(matches!(stream.poll(now + 3 * INTERVAL), Next::Sleep(None)));
        assert_eq!(stream.captures, 5);
        watch(&mut stream, 2, &[]);
        busy.write("after");
        assert!(matches!(stream.poll(now + 4 * INTERVAL), Next::Sleep(None)));
        assert_eq!(stream.captures, 5);
        assert_eq!((busy.pty.input_screen().unwrap().cols, busy.pty.human_input()), (100, 0));
        assert!(engine.agent_viewers_of("one", "lead").is_empty());
    }

    #[test]
    fn preview_clears_a_revoked_or_replaced_lead_even_with_a_frame_in_flight() {
        let (engine, _dir) = host();
        let a = Lead::start(&engine, "one");
        let b = Lead::start(&engine, "two");
        let now = Instant::now();
        let mut stream = Stream::new(engine.clone(), person());
        watch(&mut stream, 1, &[&a]);
        let old = frame(&mut stream, now);
        watch(&mut stream, 2, &[&b]);
        let new = frame(&mut stream, now);
        receipt(&mut stream, &old, true);
        b.write("pending");
        assert!(matches!(stream.poll(now + INTERVAL), Next::Sleep(None)));
        stream.recheck(&CallerContext::agent("other"));
        let denied = |stream: &mut Stream| {
            let Next::Send(bytes) = stream.poll(now + INTERVAL) else { panic!("missing revocation") };
            assert!(matches!(serde_json::from_slice(&bytes).unwrap(), Reply::Unavailable { tile: 0, .. }));
        };
        denied(&mut stream);
        receipt(&mut stream, &new, false);
        assert!(matches!(stream.poll(now + INTERVAL), Next::Sleep(None)));
        let mut again = Stream::new(engine.clone(), person());
        watch(&mut again, 1, &[&b]);
        assert!(frame(&mut again, now).frame_base.is_none());
        engine.endpoints.retire_run("two", "lead", b.tile.run);
        again.recheck(&person());
        denied(&mut again);
    }
    #[test]
    fn busy_previews_share_the_host_budget_across_replacements() {
        let (engine, _dir) = host();
        let mut leads = Vec::new();
        for index in 0..12 {
            let mut lead = Lead::start(&engine, &format!("project{index}"));
            lead.tile.max_cols = 100;
            lead.write(&"x ".repeat(75));
            leads.push(lead);
        }
        let all = leads.iter().collect::<Vec<_>>();
        let mut stream = Stream::new(engine, person());
        let now = Instant::now();
        watch(&mut stream, 1, &all);
        let mut sent = 0;
        let mut seen = Vec::new();
        loop {
            match stream.poll(now) {
                Next::Send(bytes) => {
                    sent += bytes.len();
                    assert!(sent <= PER_SECOND, "host sent {sent} bytes in one burst");
                    let Reply::Frame(f) = serde_json::from_slice(&bytes).unwrap() else { panic!("lead missing") };
                    seen.push(f.tile);
                    receipt(&mut stream, &f, true);
                }
                Next::Sleep(deadline) => {
                    assert_eq!(deadline, Some(now + Duration::from_secs(1)));
                    break;
                }
            }
        }
        assert!(seen.len() >= PER_SECOND / FRAME_LIMIT);
        watch(&mut stream, 2, &[]);
        watch(&mut stream, 3, &all);
        assert!(matches!(stream.poll(now), Next::Sleep(Some(_))), "scrolling reset the budget");
        let next = frame(&mut stream, now + Duration::from_secs(1));
        assert!(!seen.contains(&next.tile), "a busy tile starved another");
    }

    struct Client {
        socket: BufReader<UnixStream>,
        registrations: mpsc::Receiver<(PreviewWake, std::sync::Weak<()>)>,
        server: thread::JoinHandle<io::Result<()>>,
        ended: mpsc::Receiver<()>,
    }

    impl Client {
        const GUARD: Duration = Duration::from_secs(10);

        fn connect(engine: &Arc<ArmadaEngine>, caller: CallerContext) -> Self {
            let (client, host) = UnixStream::pair().unwrap();
            client.set_read_timeout(Some(Self::GUARD)).unwrap();
            let (tx, registrations) = mpsc::channel();
            let (done, ended) = mpsc::channel();
            let engine = engine.clone();
            let server = thread::spawn(move || {
                let result = engine.serve_helm_preview(caller, BufReader::new(host), |wake| {
                    let guard = Arc::new(());
                    tx.send((wake, Arc::downgrade(&guard))).map_err(|_| io::ErrorKind::BrokenPipe)?;
                    Ok(guard)
                });
                let _ = done.send(());
                result
            });
            Self { socket: BufReader::new(client), registrations, server, ended }
        }

        fn send(&mut self, request: Request) {
            let mut line = serde_json::to_vec(&request).unwrap();
            line.push(b'\n');
            self.socket.get_mut().write_all(&line).unwrap();
        }

        fn receive(&mut self) -> Reply {
            let line = crate::endpoints::read_line_bounded(&mut self.socket, FRAME_LIMIT).expect("preview socket closed or reply hang guard");
            serde_json::from_slice(&line).unwrap()
        }

        fn replace(&mut self, watch: u64, lead: Option<&Lead>) {
            self.send(Request::Watch { watch, tiles: lead.into_iter().map(|l| l.tile.clone()).collect() });
            assert!(matches!(self.receive(), Reply::Watching { watch: w } if w == watch));
        }

        fn frame(&mut self, watch: u64) -> Frame {
            let Reply::Frame(f) = self.receive() else { panic!("expected a live preview") };
            assert_eq!((f.watch, f.tile), (watch, 0));
            f
        }

        fn consume(&mut self, f: &Frame) {
            self.send(Request::Consumed { watch: f.watch, tile: f.tile, revision: f.revision, applied: true });
        }

        fn join(self) -> io::Result<()> {
            self.ended.recv_timeout(Self::GUARD).expect("preview reader or worker failed to exit");
            self.server.join().unwrap()
        }
    }

    #[test]
    fn preview_socket_coalesces_then_replaces_a_watch_and_releases_it_on_eof() {
        let (engine, _dir) = host();
        let a = Lead::start(&engine, "one");
        let b = Lead::start(&engine, "two");
        let mut client = Client::connect(&engine, person());
        client.replace(1, Some(&a));
        let (_, watch) = client.registrations.recv_timeout(Client::GUARD).unwrap();
        let first = client.frame(1);
        a.write("intermediate");
        let latest = a.write("latest");
        client.consume(&first);
        let delta = client.frame(1);
        assert_eq!((delta.frame_base, delta.seq), (Some(first.revision), latest));
        assert!(delta.changed.len() == 1 && delta.changed[0].runs[0].text == "latest!");
        a.write("cancel this update");
        client.replace(2, Some(&b));
        let second = client.frame(2);
        assert!(second.frame_base.is_none());
        client.consume(&delta);
        a.write("gone");
        client.consume(&second);
        let seq = b.write("new lead");
        assert_eq!(client.frame(2).seq, seq);
        client.replace(3, None);
        assert!(watch.upgrade().is_none());
        b.write("hidden");
        // A second barrier fences the write without using a timed silence.
        client.replace(4, None);
        client.replace(5, Some(&a));
        let (_, watch) = client.registrations.recv_timeout(Client::GUARD).unwrap();
        assert!(client.frame(5).frame_base.is_none());
        client.socket.get_ref().shutdown(Shutdown::Both).unwrap();
        client.join().unwrap();
        assert!(watch.upgrade().is_none());
    }

    #[test]
    fn preview_socket_forgets_a_quiet_run_and_an_operator_whose_access_ended() {
        let (engine, _dir) = host();
        let a = Lead::start(&engine, "one");
        let b = Lead::start(&engine, "two");
        let mut client = Client::connect(&engine, person());
        client.replace(1, Some(&a));
        let (wake, _) = client.registrations.recv_timeout(Client::GUARD).unwrap();
        let _first = client.frame(1);
        engine.endpoints.retire_run("one", "lead", a.tile.run);
        wake.changed();
        assert!(matches!(client.receive(), Reply::Unavailable { watch: 1, tile: 0 }));
        client.replace(2, Some(&b));
        let second = client.frame(2);
        client.consume(&second);
        wake.revoke();
        assert!(matches!(client.receive(), Reply::Unavailable { watch: 2, tile: 0 }));
        client.replace(3, Some(&b));
        assert!(matches!(client.receive(), Reply::Unavailable { watch: 3, tile: 0 }));
        // The reader has no more data. Rejecting a repeated watch must
        // interrupt its blocking read and join it before returning.
        client.send(Request::Watch { watch: 3, tiles: vec![] });
        assert!(client.join().is_err());
    }

    #[test]
    fn preview_socket_refuses_unnamed_people_and_agent_sockets() {
        let (engine, _dir) = host();
        let mut blank = person();
        blank.user.as_mut().unwrap().handle = " \n ".into();
        for caller in [blank, CallerContext::operator(), CallerContext { user: person().user, ..CallerContext::agent("lead") }] {
            let client = Client::connect(&engine, caller);
            assert_eq!(client.join().unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
    }

    #[test]
    fn helm_preview_route_preserves_buffered_commands_and_clears_a_retired_lead() {
        use std::io::BufRead;
        let (engine, _dir) = host();
        let a = Lead::start(&engine, "one");
        let header = serde_json::to_string(&person().user.unwrap()).unwrap();
        let watch = serde_json::to_string(&Request::Watch { watch: 1, tiles: vec![a.tile.clone()] }).unwrap();
        for people in [true, false] {
            let (mut client, server) = UnixStream::pair().unwrap();
            client.set_read_timeout(Some(Client::GUARD)).unwrap();
            writeln!(client, "HELM_PREVIEW {header}\n{watch}").unwrap();
            let host = engine.clone();
            let thread = thread::spawn(move || {
                let role = if people { Principal::Operator } else { Principal::Agent { agent_id: "lead".into(), spawn: 1 } };
                crate::endpoints::serve_rpc(&host, server, role, people)
            });
            let mut input = BufReader::new(client).lines();
            if people {
                let mut read = || serde_json::from_str::<Reply>(&input.next().unwrap().unwrap()).expect("expected a preview reply");
                assert!(matches!(read(), Reply::Watching { watch: 1 }));
                assert!(matches!(read(), Reply::Frame(_)));
                engine.endpoints.retire_run("one", "lead", a.tile.run);
                engine.broadcast(olo_armada_proto::ServerPush::TreesUpdated(vec![]));
                assert!(matches!(read(), Reply::Unavailable { watch: 1, tile: 0 }));
            } else {
                assert!(input.next().is_none());
            }
            drop(input);
            thread.join().unwrap();
        }
    }
}
