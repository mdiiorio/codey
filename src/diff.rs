//! Line diff of two texts, laid out for two editors side by side. No GPUI dependency.
//!
//! Lines are the editor's lines: `text.split('\n')`, so a trailing newline
//! leaves an empty last line, as in the editor.

use std::ops::Range;
use std::time::Duration;

use similar::{Algorithm, DiffOp, TextDiff};

/// Give up looking for a minimal diff after this long and take a coarser one.
const DIFF_TIMEOUT: Duration = Duration::from_secs(2);

/// Blank rows shown beside a line, so that the two sides stay level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pad {
    /// Zero-based line.
    pub line: usize,
    pub rows: usize,
    /// Above the line rather than below it.
    pub above: bool,
}

/// One side of the diff.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Side {
    /// Zero-based line ranges that were removed (old side) or added (new side).
    pub changed: Vec<Range<usize>>,
    /// Sorted by line; at most one per line and position.
    pub pads: Vec<Pad>,
}

impl Side {
    /// Whether `line` is in a changed range.
    #[cfg(test)]
    pub fn is_changed(&self, line: usize) -> bool {
        let i = self.changed.partition_point(|r| r.end <= line);
        self.changed.get(i).is_some_and(|r| r.contains(&line))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alignment {
    pub old: Side,
    pub new: Side,
    /// Lines removed and added.
    pub removed: usize,
    pub added: usize,
    /// Display row (same on both sides) where the first change starts.
    pub first_change_row: Option<usize>,
}

/// Number of lines the editor shows for `text`.
pub fn line_count(text: &str) -> usize {
    text.split('\n').count()
}

/// Diff `old` against `new` and work out the padding that keeps them level.
pub fn align(old: &str, new: &str) -> Alignment {
    let diff = TextDiff::configure()
        .algorithm(Algorithm::Myers)
        .timeout(DIFF_TIMEOUT)
        .diff_lines(old, new);

    let (old_lines, new_lines) = (line_count(old), line_count(new));
    let mut a = Alignment { old: Side::default(), new: Side::default(), removed: 0, added: 0, first_change_row: None };

    for op in diff.ops() {
        let (old_range, new_range) = (op.old_range(), op.new_range());
        if matches!(op, DiffOp::Equal { .. }) {
            continue;
        }
        if a.first_change_row.is_none() {
            // Nothing is padded before the first change, so lines are rows.
            a.first_change_row = Some(old_range.start);
        }
        if !old_range.is_empty() {
            a.old.changed.push(old_range.clone());
            a.removed += old_range.len();
        }
        if !new_range.is_empty() {
            a.new.changed.push(new_range.clone());
            a.added += new_range.len();
        }
        // Pad the shorter side after its part of the hunk.
        match old_range.len().cmp(&new_range.len()) {
            std::cmp::Ordering::Greater => {
                add_pad(&mut a.new, new_range.end, old_range.len() - new_range.len(), new_lines)
            }
            std::cmp::Ordering::Less => {
                add_pad(&mut a.old, old_range.end, new_range.len() - old_range.len(), old_lines)
            }
            std::cmp::Ordering::Equal => {}
        }
    }

    // The diff counts lines that end in a newline; the editor also shows the
    // empty line after a final newline. Even out that last row.
    let old_extra = old_lines - diff.old_slices().len();
    let new_extra = new_lines - diff.new_slices().len();
    if old_extra < new_extra {
        add_pad(&mut a.old, old_lines, new_extra - old_extra, old_lines);
    } else if new_extra < old_extra {
        add_pad(&mut a.new, new_lines, old_extra - new_extra, new_lines);
    }

    merge(&mut a.old.changed);
    merge(&mut a.new.changed);
    a
}

/// Add `rows` blank rows before `line`, or after the last line if `line` is past it.
fn add_pad(side: &mut Side, line: usize, rows: usize, lines: usize) {
    let pad = if line < lines { Pad { line, rows, above: true } } else { Pad { line: lines - 1, rows, above: false } };
    match side.pads.last_mut() {
        Some(last) if last.line == pad.line && last.above == pad.above => last.rows += rows,
        _ => side.pads.push(pad),
    }
}

/// Join touching ranges.
fn merge(ranges: &mut Vec<Range<usize>>) {
    let mut out: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges.drain(..) {
        match out.last_mut() {
            Some(last) if last.end >= r.start => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    *ranges = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Total rows each side shows: lines plus padding.
    fn rows(text: &str, side: &Side) -> usize {
        line_count(text) + side.pads.iter().map(|p| p.rows).sum::<usize>()
    }

    /// Lay a side out as display rows (`None` = blank row).
    fn layout<'a>(text: &'a str, side: &Side) -> Vec<Option<&'a str>> {
        let mut out = Vec::new();
        for (i, line) in text.split('\n').enumerate() {
            for p in side.pads.iter().filter(|p| p.line == i && p.above) {
                out.extend(std::iter::repeat_n(None, p.rows));
            }
            out.push(Some(line));
            for p in side.pads.iter().filter(|p| p.line == i && !p.above) {
                out.extend(std::iter::repeat_n(None, p.rows));
            }
        }
        out
    }

    /// Unchanged lines must sit on the same row on both sides.
    fn check(old: &str, new: &str) -> Alignment {
        let a = align(old, new);
        assert_eq!(rows(old, &a.old), rows(new, &a.new), "row counts differ for {old:?} / {new:?}");
        let (lo, ln) = (layout(old, &a.old), layout(new, &a.new));
        let mut oi = 0;
        let mut ni = 0;
        for (o, n) in lo.iter().zip(&ln) {
            if let (Some(o), Some(n)) = (o, n) {
                if !a.old.is_changed(oi) && !a.new.is_changed(ni) {
                    assert_eq!(o, n, "unchanged lines out of step");
                }
            }
            oi += usize::from(o.is_some());
            ni += usize::from(n.is_some());
        }
        a
    }

    #[test]
    fn identical() {
        let a = check("a\nb\n", "a\nb\n");
        assert!(a.old.changed.is_empty() && a.new.changed.is_empty());
        assert!(a.old.pads.is_empty() && a.new.pads.is_empty());
        assert_eq!(a.first_change_row, None);
    }

    #[test]
    fn insertion_pads_old_side() {
        let a = check("a\nc\n", "a\nb1\nb2\nc\n");
        assert_eq!(a.new.changed, vec![1..3]);
        assert!(a.old.changed.is_empty());
        assert_eq!(a.old.pads, vec![Pad { line: 1, rows: 2, above: true }]);
        assert_eq!((a.removed, a.added), (0, 2));
        assert_eq!(a.first_change_row, Some(1));
    }

    #[test]
    fn deletion_pads_new_side() {
        let a = check("a\nb\nc\n", "a\nc\n");
        assert_eq!(a.old.changed, vec![1..2]);
        assert_eq!(a.new.pads, vec![Pad { line: 1, rows: 1, above: true }]);
    }

    #[test]
    fn replacement_pads_shorter_side() {
        let a = check("a\nx\nc\n", "a\ny1\ny2\ny3\nc\n");
        assert_eq!(a.old.changed, vec![1..2]);
        assert_eq!(a.new.changed, vec![1..4]);
        assert_eq!(a.old.pads, vec![Pad { line: 2, rows: 2, above: true }]);
        assert!(a.new.pads.is_empty());
    }

    #[test]
    fn append_at_end_pads_below_last_line() {
        let a = check("a", "a\nb\nc");
        assert_eq!(a.old.pads, vec![Pad { line: 0, rows: 2, above: false }]);
    }

    #[test]
    fn new_file_and_deleted_file() {
        let a = check("", "x\ny\n");
        assert_eq!(a.new.changed, vec![0..2]);
        assert_eq!(a.first_change_row, Some(0));
        let a = check("x\ny\n", "");
        assert_eq!(a.old.changed, vec![0..2]);
    }

    #[test]
    fn trailing_newline_difference() {
        check("a\nb", "a\nb\n");
        check("a\nb\n", "a\nb");
        check("a\n", "b");
    }

    #[test]
    fn many_hunks() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        let new = "1\n2a\n3\n5\n6\n6b\n6c\n7\n9\n10\n";
        let a = check(old, new);
        assert_eq!(a.first_change_row, Some(1));
        assert!(a.removed > 0 && a.added > 0);
    }

    #[test]
    fn is_changed_lookup() {
        let s = Side { changed: vec![2..4, 7..8], pads: vec![] };
        let hits: Vec<_> = (0..10).filter(|&l| s.is_changed(l)).collect();
        assert_eq!(hits, vec![2, 3, 7]);
    }
}
