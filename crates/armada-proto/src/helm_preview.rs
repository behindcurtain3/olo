//! Visible lead terminals on a dedicated, ordered connection. The index of a
//! tile is local to one watch. Never include terminal text in diagnostics.

use serde::{Deserialize, Serialize};

pub const HELM_PREVIEW_HEADER: &str = "HELM_PREVIEW";
pub const VERSION: u8 = 1;
pub const FRAME_LIMIT: usize = 8 * 1024;
pub const MAX_TILES: usize = 64;
pub const MAX_COLS: u16 = 160;
pub const MAX_ROWS: u16 = 60;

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
    pub fn valid(&self) -> bool {
        self.run != 0
            && (1..=MAX_COLS).contains(&self.max_cols)
            && (1..=MAX_ROWS).contains(&self.max_rows)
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
    Frame(Frame),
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
            } else if run.width > 2 {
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
        if self.cols == 0
            || self.rows == 0
            || self.cols > bounds.max_cols
            || self.rows > bounds.max_rows
            || self.cols > self.source_cols
            || self.omitted_right != (self.cols < self.source_cols)
            || self.top.checked_add(self.rows).is_none_or(|bottom| bottom > self.source_rows)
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
            for row in self.changed {
                let index = row.y as usize;
                old.changed[index] = row;
            }
            old.seq = self.seq;
            old.revision = self.revision;
        } else {
            if self.changed.len() != self.rows as usize || screen.as_ref().is_some_and(|old| old.watch == self.watch && self.revision <= old.revision) {
                return false;
            }
            *screen = Some(self);
        }
        true
    }

    /// Keep the latest rows and entire glyphs. Fit the full frame first so
    /// a receiver can request it again without changing the crop.
    pub fn bounded(mut self) -> Option<Self> {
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
            if next.changed.is_empty() {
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
            changed: (0..6).map(|y| Row { y, runs: line.clone() }).collect(),
        }
        .bounded()
        .unwrap();
        assert!(Reply::Frame(frame.clone()).encode().is_some(), "frame exceeded the per-tile budget");
        assert!(frame.omitted_right && frame.top + frame.rows == 6);
        assert!(frame.changed.iter().all(|row| !row.runs.is_empty() && row.runs.iter().all(|r| r.x + r.width <= frame.cols && (r.text == "界" || r.text.is_ascii()))));
    }
}
