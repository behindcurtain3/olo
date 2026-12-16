//! Keep the part of a file name or window title that tells it from its neighbours.
//! The folder worker or tab strip compares names. Only a label being drawn needs
//! the font or the width of its column.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};
use unicode_segmentation::UnicodeSegmentation;

/// The last two places where a group of names splits into smaller groups.
/// Each position counts whole graphemes.
/// A literal ellipsis in another name can also make an abbreviation ambiguous.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Difference {
    at: usize,
    earlier: usize,
    overlap: bool,
    literal: Option<Arc<Literals>>,
}

#[derive(Debug, PartialEq, Eq)]
struct Literals {
    names: Vec<String>,
    key: u64,
}

/// Return one hint per name, in the caller's order. In lexical order a name
/// shares its longest prefix with one of the two adjacent distinct names.
/// Equal window titles stay equal.
pub fn differences<'a>(names: impl Iterator<Item = &'a str>) -> Vec<Difference> {
    let mut order: Vec<_> = names.enumerate().collect();
    order.sort_unstable_by_key(|&(_, name)| name);
    let literal: Vec<_> = order.iter().filter(|(_, name)| name.contains('…')).map(|&(_, name)| name.to_owned()).collect();
    let literal = (!literal.is_empty()).then(|| {
        let mut hash = DefaultHasher::new();
        literal.hash(&mut hash);
        Arc::new(Literals { names: literal, key: hash.finish() })
    });
    let mut result = vec![Difference { literal, ..Default::default() }; order.len()];
    let mut splits = Vec::with_capacity(order.len());
    for pair in order.windows(2) {
        let (a, b) = (pair[0].1, pair[1].1);
        if a == b {
            splits.push(None);
            continue;
        }
        let mut prefix = 0;
        let mut bytes = 0;
        for (x, y) in a.graphemes(true).zip(b.graphemes(true)) {
            if x != y {
                break;
            }
            prefix += 1;
            bytes += x.len();
        }
        // In “0001” and “00001” even the first differing digit can
        // land in identical tails. Start those tails at the difference.
        let overlap = a.len() != b.len() && (a.ends_with(&b[bytes..]) || b.ends_with(&a[bytes..]));
        splits.push(Some((prefix, overlap)));
    }
    // Walking from each side, keep the splits that still apply to this
    // name. Each enters and leaves the stack once. For bed A and bed B
    // with seasons 01 and 02 each, the season alone is ambiguous.
    let mut stack = Vec::new();
    for reverse in [false, true] {
        stack.clear();
        for i in 0..splits.len() {
            let j = if reverse { splits.len() - 1 - i } else { i };
            if let Some((at, overlap)) = splits[j] {
                while stack.last().is_some_and(|&(p, _)| p >= at) {
                    stack.pop();
                }
                stack.push((at, overlap));
            }
            let hint = &mut result[order[j + usize::from(!reverse)].0];
            for &(at, overlap) in stack.iter().rev().take(2) {
                if at > hint.at {
                    hint.earlier = hint.at;
                    hint.at = at;
                    hint.overlap = overlap;
                } else if at == hint.at {
                    hint.overlap |= overlap;
                } else {
                    hint.earlier = hint.earlier.max(at);
                }
            }
        }
    }
    result
}

impl Difference {
    /// Part of the row cache key. When a folder contains literal ellipses,
    /// a new listing can change which abbreviations are available.
    pub fn key(&self) -> (usize, usize, bool, Option<u64>) {
        (self.at, self.earlier, self.overlap, self.literal.as_ref().map(|l| l.key))
    }

    /// Shorten an overflowing name. Count both ellipses against the tab's
    /// character limit and measure complete candidates, including the extension.
    /// Tabs keep their usual end cut if it already shows the difference.
    pub fn shorten(&self, name: &str, tab_limit: Option<usize>, fits: impl Fn(&str) -> bool) -> String {
        let limit = tab_limit.unwrap_or(usize::MAX);
        let mut offsets: Vec<_> = name.grapheme_indices(true).map(|(i, _)| i).collect();
        let n = offsets.len();
        offsets.push(name.len());
        let at = self.at.min(n);
        let earlier = self.earlier.min(at);
        // Prefer a nearby word boundary over a stray letter beside an
        // ellipsis. Never trim the grapheme that separates two names.
        let space = |i: usize| name[offsets[i]..offsets[i + 1]].chars().all(char::is_whitespace);
        let part = |mut a: usize, mut b: usize| {
            let first = if (a..b).contains(&earlier) { earlier } else { at };
            let last = if (a..b).contains(&at) { at } else { earlier };
            if a > 0 && !space(a - 1) {
                let end = if (a..b).contains(&first) { first } else { b.saturating_sub(1) };
                if let Some(i) = (a..end.min(a + 6)).find(|&i| space(i)) {
                    a = i + 1;
                }
            }
            if b < n && !space(b) {
                let start = if (a..b).contains(&last) { last + 1 } else { a + 1 };
                if let Some(i) = (start.max(b.saturating_sub(8))..b).rev().find(|&i| space(i)) {
                    b = i;
                }
            }
            &name[offsets[a]..offsets[b]]
        };
        let candidate = |keep: usize| {
            if tab_limit.is_some() && keep > at {
                let end = name[..offsets[keep]].trim_end().len().max(offsets[at + 1]);
                return format!("{}…", &name[..end]);
            }
            let left = if at == 0 { keep.div_ceil(2) } else { keep / 2 };
            let right = n - (keep - left);
            if self.overlap && at >= right {
                return format!("{}…{}", part(0, keep - (n - at)), &name[offsets[at]..]);
            }
            let hidden = |i| (left..right).contains(&i);
            if !hidden(at) && (earlier == 0 || !hidden(earlier)) {
                return format!("{}…{}", part(0, left), part(right, n));
            }
            // The difference falls inside the cut. Keep some of the word
            // around it too, and allow for a compound extension.
            let head = keep / 3;
            let focus = if hidden(at) { at } else { earlier };
            let tail = keep.div_ceil(3).max(if focus < at { n - at } else { 0 }).min(keep - head - 1);
            let middle = keep - head - tail;
            let first = focus.saturating_sub(middle * 2 / 3).clamp(head, n - tail - middle);
            format!("{}…{}…{}", part(0, head), part(first, first + middle), part(n - tail, n))
        };
        let available = |s: &str| self.literal.as_ref().is_none_or(|l| l.names.binary_search_by(|other| other.as_str().cmp(s)).is_err());
        let mut best = String::new();
        let mut lo = 0;
        let mut hi = n.min(limit).saturating_sub(1);
        while lo < hi {
            let keep = (lo + hi).div_ceil(2);
            let shown = candidate(keep);
            if (shown.len() <= limit || shown.graphemes(true).count() <= limit) && fits(&shown) {
                best = shown;
                lo = keep;
            } else {
                hi = keep - 1;
            }
        }
        // A literal name rules out only this spelling, not longer ones.
        if !best.is_empty() && available(&best) {
            return best;
        }
        while lo > 1 {
            lo -= 1;
            let shorter = candidate(lo);
            if available(&shorter) && shorter.graphemes(true).count() <= limit && fits(&shorter) {
                return shorter;
            }
        }
        if limit > 0 && available("…") && fits("…") { "…".to_owned() } else { String::new() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_bed_keeps_both_seasons() {
        let beds = ["A", "B"].into_iter().flat_map(|bed| ["01", "02"].map(|season| (bed, season)));
        let names: Vec<_> = beds.clone().map(|(bed, season)| format!("Garden planting plan for bed {bed} before the first spring frost season {season}.txt")).collect();
        let hints = differences(names.iter().map(String::as_str));
        for limit in [None, Some(22)] {
            for ((bed, season), (name, hint)) in beds.clone().zip(names.iter().zip(&hints)) {
                let shown = hint.shorten(name, limit, |s| s.chars().count() <= 22);
                assert!(shown.contains(&format!("bed {bed}")) && shown.ends_with(&format!("{season}.txt")), "{shown}");
            }
        }
    }

    #[test]
    fn extra_spaces_and_longer_names_are_visible() {
        for names in [["Spring planting plan for garden beds", "Spring planting plan  for garden beds"], ["Spring planting plan for garden beds", "Spring planting plan for garden beds 2"]] {
            let hints = differences(names.into_iter());
            for limit in [None, Some(20), Some(21), Some(22)] {
                let labels = [0, 1].map(|i| hints[i].shorten(names[i], limit, |s| s.chars().count() <= 22));
                assert_ne!(labels[0], labels[1], "{names:?}");
            }
        }
    }

    #[test]
    fn a_middle_difference_survives_a_long_common_ending() {
        let a = "Garden planting plan e\u{301} for the spring season.tar.gz";
        let b = "Garden planting plan e\u{302} for the spring season.tar.gz";
        let names = [a, "Notes", b, a];
        let hints = differences(names.into_iter());
        let fit = |n: &str, h: &Difference| h.shorten(n, Some(22), |s| s.len() <= 32);
        let shown = fit(a, &hints[0]);
        assert!(shown.contains("e\u{301}") && shown.ends_with(".tar.gz"), "{shown}");
        assert_eq!(fit(a, &hints[3]), shown);
        assert!(fit(b, &hints[2]).contains("e\u{302}"));
        let with_literal = differences([a, b, &shown].into_iter());
        let shorter = fit(a, &with_literal[0]);
        assert_ne!(shorter, shown);
        assert!(shorter.contains("e\u{301}"));
    }

    #[test]
    fn repeated_digits_and_short_names() {
        let files = ["Archive 0000000000001.zip", "Archive 00000000000001.zip"];
        let hints = differences(files.into_iter());
        for limit in [None, Some(16)] {
            let label = |i: usize| hints[i].shorten(files[i], limit, |s| s.chars().count() <= 16);
            assert_ne!(label(0), label(1));
            assert!(label(0).ends_with("1.zip") && label(1).ends_with("01.zip"));
        }
        let names = ["草🌱", "草🌿"];
        let hints = differences(names.into_iter());
        assert_eq!(hints[0].shorten(names[0], Some(2), |s| !s.contains('草')), "…🌱");
        assert_eq!(hints[1].shorten(names[1], None, |_| false), "");
    }
}
