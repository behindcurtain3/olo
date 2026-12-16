//! The host's preview workers sleep until a subscribed terminal changes.
//! The reader never copies output into preview queues.

use super::PtySession;
use olo_armada_proto::helm_preview::{Frame, Ink, Layout, Row, Run};
use olo_rex_vt::GhosttyTerminal;
use olo_rex_vt::{CellWide, RenderCell, RenderRow, RenderState, UnderlineStyle, VtError};
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};

/// Registration, change notification and capture share the existing terminal
/// lock. This closes the gap between taking a frame and waiting for a write.
pub(super) struct Screen {
    term: GhosttyTerminal,
    watching: Vec<Weak<Signal>>,
    #[cfg(test)]
    pub(super) wakes: std::sync::atomic::AtomicUsize,
}

impl std::ops::Deref for Screen {
    type Target = GhosttyTerminal;
    fn deref(&self) -> &Self::Target {
        &self.term
    }
}

impl std::ops::DerefMut for Screen {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.term
    }
}

impl Screen {
    pub(super) fn new(term: GhosttyTerminal) -> Self {
        Self {
            term,
            watching: Vec::new(),
            #[cfg(test)]
            wakes: Default::default(),
        }
    }

    pub(super) fn changed(&mut self) {
        self.notify(false);
    }

    // A worker waiting for a slow client has already seen the dirty bit.
    // Wake it again so it can clear the tile without waiting for a receipt.
    pub(super) fn ended(&mut self) {
        self.notify(true);
    }

    fn notify(&mut self, ended: bool) {
        self.watching.retain(|watch| {
            let Some(signal) = watch.upgrade() else { return false };
            if !signal.dirty.swap(true, Ordering::Release) || ended {
                #[cfg(test)]
                self.wakes.fetch_add(1, Ordering::Relaxed);
                signal.worker.unpark();
            }
            true
        });
    }
}

struct Signal {
    dirty: AtomicBool,
    worker: std::thread::Thread,
}

/// One subscription on the calling worker. It never keeps the PTY alive.
pub struct Preview {
    session: Weak<PtySession>,
    signal: Arc<Signal>,
    state: RenderState,
}

impl Drop for Preview {
    fn drop(&mut self) {
        if let Some(session) = self.session.upgrade() {
            let mine = Arc::downgrade(&self.signal);
            session.term.lock().unwrap_or_else(|e| e.into_inner()).watching.retain(|s| !s.ptr_eq(&mine));
        }
    }
}

impl Preview {
    pub fn subscribe(session: &Arc<PtySession>) -> Result<Self, VtError> {
        let state = RenderState::new()?;
        let signal = Arc::new(Signal { dirty: AtomicBool::new(true), worker: std::thread::current() });
        session.term.lock().unwrap_or_else(|e| e.into_inner()).watching.push(Arc::downgrade(&signal));
        Ok(Self { session: Arc::downgrade(session), signal, state })
    }

    pub fn alive(&self) -> bool {
        self.session.upgrade().is_some_and(|s| s.is_alive())
    }

    pub fn dirty(&self) -> bool {
        self.signal.dirty.load(Ordering::Acquire)
    }

    /// A lost base needs a new complete frame even if the program is idle.
    pub fn refresh(&self) {
        self.signal.dirty.store(true, Ordering::Release);
    }

    pub fn capture(&mut self, watch: u64, tile: u16, revision: u64, cols: u16, rows: u16) -> Result<Option<Frame>, VtError> {
        let session = self.session.upgrade().ok_or(VtError::InvalidValue)?;
        let Some(screen) = read(&session, &mut self.state, &self.signal.dirty)? else { return Ok(None) };
        let (source_cols, source_rows) = self.state.size();
        let (cols, rows) = (cols.min(source_cols), rows.min(source_rows));
        // Keep a fresh prompt near the top visible until the screen fills.
        let cursor = self.state.cursor().viewport_pos.map_or(0, |(_, y)| y + 1);
        let used = screen.rows.iter().rposition(|r| r.cells.iter().any(|c| c.codepoint != 0 || c.bg.is_some())).map_or(0, |i| i as u16 + 1);
        let top = used.max(cursor).min(source_rows).saturating_sub(rows);
        let layout = (cols == source_cols && rows == source_rows).then(|| {
            let wrapped = screen
                .rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.wrap)
                .map(|(y, r)| {
                    let spacer = r.cells.last().is_some_and(|c| c.wide == CellWide::SpacerHead);
                    (y as u16, cols - u16::from(spacer && cols > 1))
                })
                .collect();
            let cursor = self.state.cursor();
            Layout { wrapped, cursor: cursor.viewport_pos.filter(|_| cursor.visible), alternate: screen.alternate }
        });
        let changed = screen.rows.into_iter().skip(top.into()).take(rows.into()).enumerate().map(|(y, row)| Row { y: y as u16, runs: runs(row.cells, cols) }).collect();
        Ok(Some(Frame { watch, tile, revision, frame_base: None, seq: screen.seq, source_cols, source_rows, top, cols, rows, omitted_right: cols < source_cols, layout, changed }))
    }
}

pub(super) struct Capture {
    alternate: bool,
    pub(super) seq: u64,
    pub(super) rows: Vec<RenderRow>,
}

pub(super) fn read(session: &PtySession, state: &mut RenderState, dirty: &AtomicBool) -> Result<Option<Capture>, VtError> {
    let (seq, alternate) = {
        // Only the worker waits for a busy lock. It wakes on release, with
        // no retries or timer. Ground includes both VT and UTF-8 boundaries.
        let term = session.term.lock().map_err(|_| VtError::InvalidValue)?;
        dirty.store(false, Ordering::Release);
        use olo_rex_vt::ffi;
        let mut stop = ffi::GhosttyTerminalWriteStop { size: std::mem::size_of::<ffi::GhosttyTerminalWriteStop>(), ..Default::default() };
        // SAFETY: the session lock guards this unshared terminal. A null
        // buffer of length zero probes the boundary without consuming input.
        let result = unsafe { ffi::ghostty_terminal_vt_write_until(term.raw(), std::ptr::null(), 0, ffi::GHOSTTY_TERMINAL_BOUNDARY_GROUND, &mut stop) };
        if result == ffi::GHOSTTY_NO_VALUE {
            return Ok(None);
        }
        if result != ffi::GHOSTTY_SUCCESS || stop.reached != ffi::GHOSTTY_TERMINAL_BOUNDARY_GROUND || !term.is_viewport_at_bottom() {
            return Err(VtError::InvalidValue);
        }
        state.begin_update(&term)?;
        (session.seq.load(Ordering::Acquire), term.active_screen() == olo_rex_vt::ScreenKind::Alternate)
    };
    state.end_update()?;
    let mut rows = state.extract_rows(&state.colors().palette, false)?;
    for row in &mut rows {
        row.raw = Default::default();
        for cell in &mut row.cells {
            if cell.style.invisible {
                *cell = RenderCell { codepoint: 0, grapheme: String::new(), wide: CellWide::Narrow, fg: None, bg: None, style: Default::default(), hyperlink: false };
            }
        }
    }
    Ok(Some(Capture { seq, rows, alternate }))
}

fn runs(cells: Vec<RenderCell>, cols: u16) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for (x, cell) in cells.into_iter().take(cols.into()).enumerate() {
        let x = x as u16;
        let width = match cell.wide {
            CellWide::Wide if x + 1 < cols => 2,
            CellWide::Narrow => 1,
            _ => continue,
        };
        let ch = char::from_u32(cell.codepoint).filter(|c| !c.is_control()).unwrap_or(' ');
        let s = cell.style;
        if ch == ' ' && cell.grapheme.is_empty() && cell.bg.is_none() && !s.inverse && !s.strikethrough && !s.overline && s.underline == UnderlineStyle::None {
            continue;
        }
        let rgb = |c: olo_rex_vt::Rgb| [c.r, c.g, c.b];
        let marks = ((s.bold as u8) * Ink::BOLD)
            | ((s.faint as u8) * Ink::FAINT)
            | ((s.italic as u8) * Ink::ITALIC)
            | (((s.underline != UnderlineStyle::None) as u8) * Ink::UNDERLINE)
            | ((s.strikethrough as u8) * Ink::STRIKE)
            | ((s.inverse as u8) * Ink::INVERSE)
            | ((s.overline as u8) * Ink::OVERLINE);
        let ink = Ink { fg: cell.fg.map(rgb), bg: cell.bg.map(rgb), marks };
        if width == 1
            && ch.is_ascii()
            && cell.grapheme.is_empty()
            && let Some(last) = runs.last_mut()
            && last.ink == ink
            && last.x + last.width == x
            && last.text.is_ascii()
            && last.text.len() == last.width as usize
        {
            last.text.push(ch);
            last.width += 1;
        } else {
            let text = if cell.grapheme.is_empty() { ch.to_string() } else { cell.grapheme };
            runs.push(Run { x, width, text, ink });
        }
    }
    runs
}
