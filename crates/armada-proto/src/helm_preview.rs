//! Visible lead terminals on a dedicated, ordered connection. The index of a
//! tile is local to one watch. Never include terminal text in diagnostics.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

pub const HELM_PREVIEW_HEADER: &str = "HELM_PREVIEW";
pub const VERSION: u8 = 2;
pub const FRAME_LIMIT: usize = 8 * 1024;
pub const MAX_TILES: usize = 64;
pub const LEGACY: (u16, u16) = (160, 60);
pub const WHOLE: (u16, u16) = (500, 300);

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Tile {
    pub tree_id: String,
    pub lead_id: String,
    pub run: u64,
    pub pty_id: String,
    pub max_cols: u16,
    pub max_rows: u16,
}

impl Tile {
    // Only v2 clients request the full Rex grid. A v1 client on a
    // newer host still receives ordinary, single-line frames.
    pub fn whole(&self) -> bool {
        (self.max_cols, self.max_rows) == WHOLE
    }

    pub fn valid(&self) -> bool {
        self.run != 0
            && (self.whole() || ((1..=LEGACY.0).contains(&self.max_cols) && (1..=LEGACY.1).contains(&self.max_rows)))
            && [&self.tree_id, &self.lead_id, &self.pty_id].iter().all(|id| (1..=256).contains(&id.len()))
    }
}

#[derive(Serialize, Deserialize)]
pub enum Request {
    /// Replace the whole set. A watch starts at one and increases on this connection.
    Watch { watch: u64, tiles: Vec<Tile> },
    /// Send applied=false if the receiver lost the base and needs a full frame.
    Consumed { watch: u64, tile: u16, revision: u64, applied: bool },
}

#[derive(Serialize, Deserialize)]
pub enum Reply {
    Watching { watch: u64 },
    Unavailable { watch: u64, tile: u16 },
    TooDense { watch: u64, tile: u16 },
    Frame(Frame),
    Part { watch: u64, tile: u16, revision: u64, offset: usize, more: bool, data: String },
}

impl Reply {
    /// The newline belongs to both the frame and the host's byte budget.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut bytes = Vec::with_capacity(512);
        serde_json::to_writer(&mut bytes, self).ok()?;
        bytes.push(b'\n');
        (bytes.len() <= FRAME_LIMIT).then_some(bytes)
    }
}

// Keep the existing line limit and the rolling host budget. A busy screen
// can take several turns. Only its final part earns a receipt.
const PART: usize = 6000;
// Allow a 500 by 300 ASCII screen even if its text barely compresses.
const MAX_PACKED: usize = 192 * 1024;
const MAX_PLAIN: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct Buffer(Vec<u8>);

impl std::io::Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.0.len() + bytes.len() > MAX_PLAIN {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Frame {
    pub fn packets(self) -> Option<VecDeque<Vec<u8>>> {
        let (watch, tile, revision) = (self.watch, self.tile, self.revision);
        let mut buf = Buffer::default();
        serde_json::to_writer(&mut buf, &Reply::Frame(self)).ok()?;
        if buf.0.len() < FRAME_LIMIT {
            buf.0.push(b'\n');
            return Some(VecDeque::from([buf.0]));
        }
        let packed = lz4_flex::block::compress_prepend_size(&buf.0);
        if packed.len() > MAX_PACKED {
            return None;
        }
        packed
            .chunks(PART)
            .enumerate()
            .map(|(i, chunk)| {
                let offset = i * PART;
                let more = offset + chunk.len() < packed.len();
                Reply::Part { watch, tile, revision, offset, more, data: STANDARD.encode(chunk) }.encode()
            })
            .collect()
    }

    // Bound the retained screen too. A sequence of small deltas could
    // otherwise accumulate much more text than any one packet carries.
    pub fn fits_memory(&self) -> bool {
        fits_memory(self.changed.iter())
    }

    pub fn complete(&self) -> bool {
        self.top == 0 && self.rows == self.source_rows && self.cols == self.source_cols
    }
}

fn fits_memory<'a>(rows: impl Iterator<Item = &'a Row>) -> bool {
    let mut used = 0;
    for row in rows {
        used += row.runs.capacity() * size_of::<Run>() + row.runs.iter().map(|run| run.text.capacity()).sum::<usize>();
        if used > 2 * 1024 * 1024 {
            return false;
        }
    }
    true
}

/// One ordered connection. Keep at most one unfinished revision per slot.
/// A new watch or loss of access discards the corresponding partial data.
#[derive(Default)]
pub struct Decoder {
    parts: HashMap<u16, (u64, u64, Vec<u8>)>,
}

impl Decoder {
    pub fn accept(&mut self, reply: Reply) -> Result<Option<Reply>, &'static str> {
        const BAD: &str = "invalid preview part";
        match reply {
            Reply::Watching { .. } => self.parts.clear(),
            Reply::Unavailable { tile, .. } | Reply::TooDense { tile, .. } => {
                self.parts.remove(&tile);
            }
            Reply::Frame(ref f) if self.parts.contains_key(&f.tile) => return Err(BAD),
            Reply::Frame(_) => (),
            Reply::Part { watch, tile, revision, offset, more, data } => {
                if tile as usize >= MAX_TILES || data.len() > PART * 4 / 3 {
                    return Err(BAD);
                }
                let (w, r, buf) = self.parts.entry(tile).or_insert_with(|| (watch, revision, Vec::new()));
                if (*w, *r, buf.len()) != (watch, revision, offset) {
                    return Err(BAD);
                }
                let chunk = STANDARD.decode(data).map_err(|_| BAD)?;
                if chunk.is_empty() || (more && chunk.len() != PART) || offset + chunk.len() > MAX_PACKED {
                    return Err(BAD);
                }
                buf.extend_from_slice(&chunk);
                if more {
                    return Ok(None);
                }
                let (_, _, bytes) = self.parts.remove(&tile).ok_or(BAD)?;
                let (size, block) = bytes.split_first_chunk::<4>().ok_or(BAD)?;
                let len = u32::from_le_bytes(*size) as usize;
                if len > MAX_PLAIN {
                    return Err(BAD);
                }
                let mut plain = vec![0; len];
                if lz4_flex::block::decompress_into(block, &mut plain).map_err(|_| BAD)? != len {
                    return Err(BAD);
                }
                let frame = serde_json::from_slice(&plain).map_err(|_| BAD)?;
                return match frame {
                    Reply::Frame(ref f) if (f.watch, f.tile, f.revision) == (watch, tile, revision) => Ok(Some(frame)),
                    _ => Err(BAD),
                };
            }
        }
        Ok(Some(reply))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Ink {
    pub fg: Option<[u8; 3]>,
    pub bg: Option<[u8; 3]>,
    pub marks: u8,
}

impl Ink {
    pub const BOLD: u8 = 1;
    pub const FAINT: u8 = 2;
    pub const ITALIC: u8 = 4;
    pub const UNDERLINE: u8 = 8;
    pub const STRIKE: u8 = 16;
    pub const INVERSE: u8 = 32;
    pub const OVERLINE: u8 = 64;
}

/// A run of single-column ASCII cells or one complete grapheme at its native width.
/// A gap is blank. No hyperlink target, image, or concealed cell crosses this boundary.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub x: u16,
    pub width: u16,
    pub text: String,
    pub ink: Ink,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub y: u16,
    pub runs: Vec<Run>,
}

/// A complete description of the current screen, even on a delta.
/// Each pair gives a soft-wrapped row and its used width. A wide
/// glyph at the right margin can leave the last cell empty.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub wrapped: Vec<(u16, u16)>,
    pub cursor: Option<(u16, u16)>,
    pub alternate: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    pub watch: u64,
    pub tile: u16,
    pub revision: u64,
    pub frame_base: Option<u64>,
    pub seq: u64,
    pub source_cols: u16,
    pub source_rows: u16,
    pub top: u16,
    pub cols: u16,
    pub rows: u16,
    pub omitted_right: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<Layout>,
    pub changed: Vec<Row>,
}

impl Row {
    fn fits(&self, cols: u16) -> bool {
        let mut end = 0;
        for run in &self.runs {
            if run.x < end || run.width == 0 || run.width > cols.saturating_sub(run.x) || run.text.is_empty() || run.text.chars().any(char::is_control) {
                return false;
            }
            if run.text.is_ascii() {
                if run.text.len() != usize::from(run.width) {
                    return false;
                }
            } else if run.width > 2 || run.text.len() > 256 {
                return false;
            }
            end = run.x + run.width;
        }
        true
    }
}

impl Frame {
    /// Install a complete frame or patch its acknowledged rows in place.
    /// The caller discards old connection and watch IDs before this step.
    /// A missing base leaves the previous screen intact and needs a NACK.
    pub fn apply(self, screen: &mut Option<Self>, bounds: &Tile) -> bool {
        if (bounds.whole() && !self.complete())
            || self.cols == 0
            || self.rows == 0
            || self.cols > bounds.max_cols
            || self.rows > bounds.max_rows
            || self.cols > self.source_cols
            || self.omitted_right != (self.cols < self.source_cols)
            || self.top.checked_add(self.rows).is_none_or(|bottom| bottom > self.source_rows)
            || self.layout.as_ref().is_some_and(|layout| {
                !self.complete()
                    || layout.cursor.is_some_and(|(x, y)| x >= self.cols || y >= self.rows)
                    || layout.wrapped.windows(2).any(|pair| pair[0].0 >= pair[1].0)
                    || layout.wrapped.iter().any(|&(y, w)| y >= self.rows || w == 0 || !(self.cols.saturating_sub(1)..=self.cols).contains(&w))
            })
            || self.changed.windows(2).any(|pair| pair[0].y >= pair[1].y)
            || self.changed.iter().any(|row| row.y >= self.rows || !row.fits(self.cols))
        {
            return false;
        }
        if let Some(base) = self.frame_base {
            let Some(old) = screen.as_mut() else { return false };
            if !self.same_bounds(old) || self.watch != old.watch || self.tile != old.tile || old.revision != base || self.revision <= base || old.changed.len() != self.rows as usize {
                return false;
            }
            let mut changes = self.changed.iter().peekable();
            if !fits_memory(old.changed.iter().map(|r| changes.next_if(|new| new.y == r.y).unwrap_or(r))) {
                return false;
            }
            for row in self.changed {
                let index = row.y as usize;
                old.changed[index] = row;
            }
            old.layout = self.layout;
            old.seq = self.seq;
            old.revision = self.revision;
        } else {
            if !self.fits_memory() || self.changed.len() != self.rows as usize || screen.as_ref().is_some_and(|old| old.watch == self.watch && self.revision <= old.revision) {
                return false;
            }
            *screen = Some(self);
        }
        true
    }

    /// For a v1 viewer, keep the latest rows and entire glyphs. Fit the full frame first so
    /// a receiver can request it again without changing the crop.
    pub fn bounded(mut self) -> Option<Self> {
        self.layout = None;
        if self.frame_base.is_some()
            || self.changed.len() != self.rows as usize
            || self.top.checked_add(self.rows).is_none_or(|bottom| bottom > self.source_rows)
            || self.changed.iter().enumerate().any(|(i, row)| row.y as usize != i)
        {
            return None;
        }
        // Reserve the longest possible base revision. A delta can then
        // replace null with a number without crossing the frame limit.
        self.frame_base = Some(u64::MAX);
        let mut bytes = [0_u8; FRAME_LIMIT - 1];
        #[derive(Serialize)]
        enum Measure<'a> {
            Frame(&'a Frame),
        }
        while serde_json::to_writer(&mut bytes[..], &Measure::Frame(&self)).is_err() {
            if self.rows > 1 && (self.rows > 5 || self.cols <= 38) {
                let skip = self.rows.div_ceil(2);
                self.changed.drain(..skip as usize);
                self.rows -= skip;
                self.top += skip;
                for row in &mut self.changed {
                    row.y -= skip;
                }
            } else if self.cols > 1 {
                self.cols /= 2;
                self.omitted_right = true;
                for row in &mut self.changed {
                    row.runs.retain_mut(|run| {
                        if run.x >= self.cols {
                            return false;
                        }
                        let room = self.cols - run.x;
                        if run.width > room {
                            if !run.text.is_ascii() || run.width as usize != run.text.len() {
                                return false;
                            }
                            run.text.truncate(room.into());
                            run.width = room;
                        }
                        true
                    });
                }
            } else {
                return None;
            }
        }
        self.frame_base = None;
        Some(self)
    }

    fn same_bounds(&self, old: &Self) -> bool {
        (self.source_cols, self.source_rows, self.top, self.cols, self.rows) == (old.source_cols, old.source_rows, old.top, old.cols, old.rows)
    }

    /// Only an acknowledged frame from this watch can be a base. A PTY
    /// sequence can skip any number of writes between two visible changes.
    pub fn changes(&self, old: Option<&Self>) -> Option<Self> {
        let mut next = self.clone();
        if let Some(old) = old.filter(|old| self.same_bounds(old) && old.watch == self.watch && old.tile == self.tile) {
            next.frame_base = Some(old.revision);
            next.changed.retain(|row| old.changed.get(row.y as usize) != Some(row));
            if next.changed.is_empty() && self.layout == old.layout {
                return None;
            }
        }
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_size_screen_of_random_ascii_round_trips() {
        let (cols, rows) = WHOLE;
        let mut seed = 19_u32;
        let changed = (0..rows)
            .map(|y| {
                let text = (0..cols)
                    .map(|_| {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        char::from(33 + ((seed >> 16) % 94) as u8)
                    })
                    .collect();
                Row { y, runs: vec![Run { x: 0, width: cols, text, ink: Ink::default() }] }
            })
            .collect();
        let frame = Frame { watch: 1, tile: 0, revision: 1, frame_base: None, seq: 1, source_cols: cols, source_rows: rows, top: 0, cols, rows, omitted_right: false, layout: None, changed };
        let mut decoder = Decoder::default();
        let mut screen = None;
        for bytes in frame.clone().packets().expect("a plain 500 by 300 terminal") {
            assert!(screen.is_none());
            screen = decoder.accept(serde_json::from_slice(&bytes).unwrap()).unwrap();
        }
        assert!(matches!(screen, Some(Reply::Frame(f)) if f == frame));
    }

    #[test]
    fn preview_rejects_oversize_or_interrupted_transfers() {
        let mut decoder = Decoder::default();
        let part = |offset, more, data| Reply::Part { watch: 1, tile: 0, revision: 1, offset, more, data };
        assert!(decoder.accept(part(0, false, STANDARD.encode(u32::MAX.to_le_bytes()))).is_err());
        assert!(decoder.accept(part(0, true, STANDARD.encode([0; PART]))).unwrap().is_none());
        decoder.accept(Reply::Watching { watch: 2 }).unwrap();
        assert!(decoder.accept(part(PART, false, STANDARD.encode([1]))).is_err());
    }

    #[test]
    fn preview_budget_counts_json_escapes_without_splitting_a_wide_glyph() {
        let line = (0..80).map(|i| Run { x: 2 * i, width: 2, text: if i % 2 == 0 { "界" } else { "\"\\" }.into(), ink: Ink::default() }).collect::<Vec<_>>();
        let frame = Frame {
            watch: 1,
            tile: 0,
            revision: u64::MAX,
            seq: 4,
            frame_base: None,
            source_cols: 160,
            source_rows: 6,
            cols: 160,
            rows: 6,
            top: 0,
            omitted_right: false,
            layout: None,
            changed: (0..6).map(|y| Row { y, runs: line.clone() }).collect(),
        }
        .bounded()
        .unwrap();
        assert!(Reply::Frame(frame.clone()).encode().is_some(), "frame exceeded the per-tile budget");
        assert!(frame.omitted_right && frame.top + frame.rows == 6);
        assert!(frame.changed.iter().all(|row| !row.runs.is_empty() && row.runs.iter().all(|r| r.x + r.width <= frame.cols && (r.text == "界" || r.text.is_ascii()))));
    }
}
