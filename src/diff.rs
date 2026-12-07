//! Line diff of two texts, laid out for two editors side by side. No GPUI dependency.
//!
//! Lines are the editor's lines: `text.split('\n')`, so a trailing newline
//! leaves an empty last line, as in the editor.

use std::ops::Range;
use std::time::{Duration, Instant};

use similar::{Algorithm, DiffOp, TextDiff, capture_diff_slices_deadline};

/// Give up looking for a minimal diff after this long and take a coarser one.
const DIFF_TIMEOUT: Duration = Duration::from_secs(2);

/// A change with more text than this on either side gets no inline highlights.
const INLINE_MAX_BYTES: usize = 16 * 1024;

/// The inline diffs of one file together stop after this long; later changes
/// get none.
const INLINE_BUDGET: Duration = Duration::from_millis(200);

/// A change whose unchanged share (ignoring whitespace) is below this was
/// mostly rewritten, and highlighting its differences would only be noise.
const INLINE_MIN_SIMILARITY: f64 = 0.3;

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
    /// Byte ranges within changed lines that differ from the other side, by
    /// word. Only for changes with lines on both sides; never spans a newline.
    pub inline: Vec<Range<usize>>,
}

impl Side {
    /// The display row `line` (zero-based) is drawn on, after the padding
    /// rows above it.
    pub fn display_row(&self, line: usize) -> usize {
        let padded: usize = self.pads.iter().filter(|p| p.line < line || (p.line == line && p.above)).map(|p| p.rows).sum();
        line + padded
    }

    /// The line drawn on display `row`, or for a padding row the line just
    /// above it (the first line for padding at the top).
    pub fn line_at_row(&self, row: usize) -> usize {
        let mut padded = 0;
        for p in &self.pads {
            // Where this pad's rows start.
            let start = if p.above { p.line + padded } else { p.line + 1 + padded };
            if row < start {
                break;
            }
            if row < start + p.rows {
                return if p.above { p.line.saturating_sub(1) } else { p.line };
            }
            padded += p.rows;
        }
        row - padded
    }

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
    /// Display row (the same on both sides) where each change starts, in
    /// order. A change is a run of removed and/or added lines between
    /// unchanged ones.
    pub hunk_rows: Vec<usize>,
    /// For each change, the line it starts at on the old and the new side.
    /// A side with nothing in the change gives the line after it (which may be
    /// one past the last line).
    pub hunk_lines: Vec<(usize, usize)>,
    /// Every line of both sides, in order, as unchanged runs and changes.
    pub runs: Vec<Run>,
    /// Lines the editor shows on each side.
    pub old_lines: usize,
    pub new_lines: usize,
}

/// A stretch of both sides: unchanged lines, paired one to one, or a change.
/// The last run may be unchanged yet of unequal lengths: the empty line the
/// editor shows after a final newline, on one side only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub old: Range<usize>,
    pub new: Range<usize>,
    pub changed: bool,
}

/// Padding and change rows for lines that take more than one display row
/// (soft wrap).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub old: Vec<Pad>,
    pub new: Vec<Pad>,
    /// Display row (the same on both sides) where each change starts.
    pub hunk_rows: Vec<usize>,
}

impl Alignment {
    /// Lay both sides out when line `i` takes `old_rows(i)` rows on the old
    /// side and `new_rows(i)` on the new one. Each change is padded on its
    /// shorter side after its last line, and each pair of unchanged lines
    /// below the shorter of the two, so that every pair starts on the same row.
    pub fn layout(&self, old_rows: impl Fn(usize) -> usize, new_rows: impl Fn(usize) -> usize) -> Layout {
        let mut out = Layout::default();
        let mut row = 0;
        for run in &self.runs {
            if run.changed {
                out.hunk_rows.push(row);
            } else {
                for (o, n) in run.old.clone().zip(run.new.clone()) {
                    let (a, b) = (old_rows(o), new_rows(n));
                    if a < b {
                        push_pad(&mut out.old, Pad { line: o, rows: b - a, above: false });
                    } else if b < a {
                        push_pad(&mut out.new, Pad { line: n, rows: a - b, above: false });
                    }
                    row += a.max(b);
                }
            }
            // A change, or what's left of an unchanged run of unequal lengths.
            let paired = if run.changed { 0 } else { run.old.len().min(run.new.len()) };
            let (old_rest, new_rest) = (run.old.start + paired..run.old.end, run.new.start + paired..run.new.end);
            let a: usize = old_rest.clone().map(&old_rows).sum();
            let b: usize = new_rest.clone().map(&new_rows).sum();
            if a < b {
                push_pad(&mut out.old, pad_before(old_rest.end, b - a, self.old_lines));
            } else if b < a {
                push_pad(&mut out.new, pad_before(new_rest.end, a - b, self.new_lines));
            }
            row += a.max(b);
        }
        out
    }
}

/// Number of lines the editor shows for `text`.
pub fn line_count(text: &str) -> usize {
    text.split('\n').count()
}

/// The line diff of two texts, as unchanged runs and changes, with
/// consecutive changed lines merged into one change. The gutter marks and
/// the diff pane's alignment are both made from it, so a file is diffed once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineDiff {
    runs: Vec<Run>,
    /// Lines the diff counts on each side: those ending in a newline, and a
    /// last one without.
    old_end: usize,
    new_end: usize,
    /// The lengths of the texts it was made from.
    old_bytes: usize,
    new_bytes: usize,
}

impl LineDiff {
    /// Whether it could be the diff of `old` and `new`: they are as long as
    /// the texts it was made from. A cheap guard, not a comparison.
    pub fn fits(&self, old: &str, new: &str) -> bool {
        old.len() == self.old_bytes && new.len() == self.new_bytes
    }
}

/// Diff `old` against `new` by lines. Bounded by `DIFF_TIMEOUT`, past which
/// the rest is one change.
pub fn line_diff(old: &str, new: &str) -> LineDiff {
    let diff = TextDiff::configure()
        .algorithm(Algorithm::Myers)
        .timeout(DIFF_TIMEOUT)
        .diff_lines(old, new);
    let mut runs: Vec<Run> = Vec::new();
    for op in diff.ops() {
        let (old_range, new_range) = (op.old_range(), op.new_range());
        let changed = !matches!(op, DiffOp::Equal { .. });
        match runs.last_mut() {
            // Consecutive non-equal ops are one change.
            Some(last) if changed && last.changed => {
                last.old.end = old_range.end;
                last.new.end = new_range.end;
            }
            _ => runs.push(Run { old: old_range, new: new_range, changed }),
        }
    }
    LineDiff { runs, old_end: diff.old_slices().len(), new_end: diff.new_slices().len(), old_bytes: old.len(), new_bytes: new.len() }
}

/// Diff `old` against `new` and work out the padding that keeps them level.
pub fn align(old: &str, new: &str) -> Alignment {
    align_with(old, new, &line_diff(old, new))
}

/// `align` with the line diff of `old` and `new` already made.
pub fn align_with(old: &str, new: &str, diff: &LineDiff) -> Alignment {
    let (old_lines, new_lines) = (line_count(old), line_count(new));
    let mut a = Alignment {
        old: Side::default(),
        new: Side::default(),
        removed: 0,
        added: 0,
        hunk_rows: Vec::new(),
        hunk_lines: Vec::new(),
        runs: Vec::new(),
        old_lines,
        new_lines,
    };

    for run in diff.runs.iter().filter(|r| r.changed) {
        a.hunk_lines.push((run.old.start, run.new.start));
        if !run.old.is_empty() {
            a.old.changed.push(run.old.clone());
            a.removed += run.old.len();
        }
        if !run.new.is_empty() {
            a.new.changed.push(run.new.clone());
            a.added += run.new.len();
        }
    }
    a.runs = diff.runs.clone();
    // The diff counts lines that end in a newline; the editor also shows the
    // empty line after a final newline.
    let (old_end, new_end) = (diff.old_end, diff.new_end);
    if old_end < old_lines || new_end < new_lines {
        a.runs.push(Run { old: old_end..old_lines, new: new_end..new_lines, changed: false });
    }

    // Unwrapped, every line is one row.
    let unwrapped = a.layout(|_| 1, |_| 1);
    a.old.pads = unwrapped.old;
    a.new.pads = unwrapped.new;
    a.hunk_rows = unwrapped.hunk_rows;

    merge(&mut a.old.changed);
    merge(&mut a.new.changed);

    let (old_starts, new_starts) = (line_starts(old), line_starts(new));
    let deadline = Instant::now() + INLINE_BUDGET;
    for run in a.runs.iter().filter(|r| r.changed) {
        let (old_lines, new_lines) = (run.old.clone(), run.new.clone());
        if old_lines.is_empty() || new_lines.is_empty() || Instant::now() >= deadline {
            continue;
        }
        let old_bytes = old_starts[old_lines.start]..old_starts[old_lines.end];
        let new_bytes = new_starts[new_lines.start]..new_starts[new_lines.end];
        if old_bytes.len() > INLINE_MAX_BYTES || new_bytes.len() > INLINE_MAX_BYTES {
            continue;
        }
        if let Some((o, n)) = inline_changes(old, old_bytes, new, new_bytes, deadline) {
            a.old.inline.extend(o);
            a.new.inline.extend(n);
        }
    }

    a
}

/// How a run of lines in the working tree differs from the base.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkKind {
    Added,
    Modified,
    /// Lines were removed here; the mark's range is empty.
    Deleted,
    /// Lines that are shown but gone from the working tree: the `HEAD`
    /// version of a deleted file.
    Removed,
}

/// A gutter mark for one change, in byte offsets of the new text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub kind: MarkKind,
    /// The changed lines, from the start of the first to the start of the line
    /// after the last (or the end of the text). Empty for `Deleted`: the start
    /// of the line below the removed ones, or the end of the text.
    pub bytes: Range<usize>,
}

/// F7 / Shift+F7 over gutter marks: the first of `lines` (sorted, the line
/// each change starts on) after `from`, or the last one before it.
pub fn step(lines: &[usize], from: usize, down: bool) -> Option<usize> {
    if down { lines.iter().copied().find(|&l| l > from) } else { lines.iter().rev().copied().find(|&l| l < from) }
}

/// The marks for a deleted file shown as its `HEAD` text: all of it removed,
/// as one change. An empty file gets the short mark of a removal.
pub fn removed_marks(text: &str) -> Vec<Mark> {
    let kind = if text.is_empty() { MarkKind::Deleted } else { MarkKind::Removed };
    vec![Mark { kind, bytes: 0..text.len() }]
}

/// The changes from `old` to `new` as gutter marks on `new`: lines added,
/// lines modified (a change with lines on both sides), and places where lines
/// were removed. The app makes them with `marks` from a `LineDiff` it keeps.
#[cfg(test)]
pub fn gutter_marks(old: &str, new: &str) -> Vec<Mark> {
    marks(&line_diff(old, new), new)
}

/// `gutter_marks` from the line diff of a base and `new`.
pub fn marks(diff: &LineDiff, new: &str) -> Vec<Mark> {
    // Byte offset of each line start in `new`, plus the end of the text.
    let starts = line_starts(new);
    let offset = |line: usize| starts.get(line).copied().unwrap_or(new.len());
    let mark = |run: &Run| {
        let bytes = offset(run.new.start)..offset(run.new.end);
        match (run.old.is_empty(), run.new.is_empty()) {
            (_, true) => Mark { kind: MarkKind::Deleted, bytes: bytes.start..bytes.start },
            (true, false) => Mark { kind: MarkKind::Added, bytes },
            (false, false) => Mark { kind: MarkKind::Modified, bytes },
        }
    };
    diff.runs.iter().filter(|r| r.changed).map(mark).collect()
}

/// Byte offset of each line start in `text`, plus the end of the text.
fn line_starts(text: &str) -> Vec<usize> {
    let mut starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    if starts.last() != Some(&text.len()) {
        starts.push(text.len());
    }
    starts
}

/// Split `text` into tokens for the inline diff, with their byte offsets: runs
/// of letters, digits and `_`, runs of spaces and tabs, and any other single
/// character (a newline included).
fn tokens(text: &str) -> Vec<(usize, &str)> {
    #[derive(PartialEq)]
    enum Kind {
        Word,
        Space,
        Other,
    }
    let kind = |c: char| match c {
        c if c.is_alphanumeric() || c == '_' => Kind::Word,
        ' ' | '\t' => Kind::Space,
        _ => Kind::Other,
    };
    let mut out = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        let k = kind(c);
        let mut end = start + c.len_utf8();
        if k != Kind::Other {
            while let Some(&(i, next)) = chars.peek() {
                if kind(next) != k {
                    break;
                }
                end = i + next.len_utf8();
                chars.next();
            }
        }
        out.push((start, &text[start..end]));
    }
    out
}

/// The byte ranges that differ between `old[old_bytes]` and `new[new_bytes]`,
/// by token, split at newlines. `None` when the two were mostly rewritten.
///
/// Runs of blanks are left out of the diff itself: every space equals every
/// other, so they would pull the alignment towards matching spaces instead of
/// words (a moved clause would then look like a rewrite). A change in the
/// blanks between two tokens that match is marked afterwards.
fn inline_changes(
    old: &str,
    old_bytes: Range<usize>,
    new: &str,
    new_bytes: Range<usize>,
    deadline: Instant,
) -> Option<(Vec<Range<usize>>, Vec<Range<usize>>)> {
    let (old_text, new_text) = (&old[old_bytes.clone()], &new[new_bytes.clone()]);
    let solid_tokens = |text| -> Vec<(usize, &str)> {
        tokens(text).into_iter().filter(|t| !t.1.starts_with([' ', '\t'])).collect()
    };
    let (ot, nt) = (solid_tokens(old_text), solid_tokens(new_text));
    let (ow, nw): (Vec<&str>, Vec<&str>) = (ot.iter().map(|t| t.1).collect(), nt.iter().map(|t| t.1).collect());
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &ow, &nw, Some(deadline));

    let solid = |t: &str| t.chars().filter(|c| !c.is_whitespace()).count();
    let total: usize = ow.iter().chain(&nw).map(|t| solid(t)).sum();
    let mut same = 0;
    let (mut old_out, mut new_out) = (Vec::new(), Vec::new());
    // The byte range of a run of tokens, offset into the whole text.
    let span = |toks: &[(usize, &str)], base: usize, r: Range<usize>| {
        let start = toks[r.start].0;
        let last = toks[r.end - 1];
        base + start..base + last.0 + last.1.len()
    };
    // The blanks before token `i` (after the last one, for `i == len`), as a
    // range of the side's own text.
    let gap = |toks: &[(usize, &str)], len: usize, i: usize| {
        let start = if i == 0 { 0 } else { toks[i - 1].0 + toks[i - 1].1.len() };
        start..toks.get(i).map_or(len, |t| t.0)
    };
    let mut gaps = |oi: usize, ni: usize| {
        let (og, ng) = (gap(&ot, old_text.len(), oi), gap(&nt, new_text.len(), ni));
        if old_text[og.clone()] != new_text[ng.clone()] {
            if !og.is_empty() {
                old_out.push(old_bytes.start + og.start..old_bytes.start + og.end);
            }
            if !ng.is_empty() {
                new_out.push(new_bytes.start + ng.start..new_bytes.start + ng.end);
            }
        }
    };
    for op in &ops {
        let (o, n) = (op.old_range(), op.new_range());
        if matches!(op, DiffOp::Equal { .. }) {
            same += 2 * ow[o.clone()].iter().map(|t| solid(t)).sum::<usize>();
            // The blanks between two matching tokens, and at the two ends.
            // Those next to a changed token are left to that change.
            for k in 0..o.len() {
                if k > 0 || (o.start == 0 && n.start == 0) {
                    gaps(o.start + k, n.start + k);
                }
            }
            if o.end == ot.len() && n.end == nt.len() {
                gaps(o.end, n.end);
            }
        }
    }
    for op in &ops {
        let (o, n) = (op.old_range(), op.new_range());
        if matches!(op, DiffOp::Equal { .. }) {
            continue;
        }
        if !o.is_empty() {
            old_out.push(span(&ot, old_bytes.start, o));
        }
        if !n.is_empty() {
            new_out.push(span(&nt, new_bytes.start, n));
        }
    }
    if total == 0 || (same as f64) < INLINE_MIN_SIMILARITY * total as f64 {
        return None;
    }
    Some((split_lines(old, old_out), split_lines(new, new_out)))
}

/// Join touching ranges, then split them at newlines, leaving the newlines out.
/// Each piece loses the spaces at its ends (such as indentation) unless it is
/// nothing but spaces, so that a whitespace-only edit still shows.
fn split_lines(text: &str, mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    merge(&mut ranges);
    let mut out = Vec::new();
    let mut push = |r: Range<usize>| {
        let s = &text[r.clone()];
        let trimmed = s.trim();
        if trimmed.is_empty() {
            out.push(r);
        } else {
            let start = r.start + (s.len() - s.trim_start().len());
            out.push(start..start + trimmed.len());
        }
    };
    for r in ranges {
        let mut start = r.start;
        for (i, _) in text[r.clone()].match_indices('\n') {
            let nl = r.start + i;
            if nl > start {
                push(start..nl);
            }
            start = nl + 1;
        }
        if r.end > start {
            push(start..r.end);
        }
    }
    out
}

/// `rows` blank rows before `line`, or after the last line if `line` is past it.
fn pad_before(line: usize, rows: usize, lines: usize) -> Pad {
    if line < lines { Pad { line, rows, above: true } } else { Pad { line: lines - 1, rows, above: false } }
}

/// Add `pad`, joining it to the last one if that is at the same place.
fn push_pad(pads: &mut Vec<Pad>, pad: Pad) {
    match pads.last_mut() {
        Some(last) if last.line == pad.line && last.above == pad.above => last.rows += pad.rows,
        _ => pads.push(pad),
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

    #[test]
    fn marks_and_alignment_share_one_diff() {
        let old = "a\nb\nc\nd\ne\nf\n";
        let new = "a\nB\nc\nd\nx\ny\nf\ng";
        let diff = line_diff(old, new);
        let marks = super::marks(&diff, new);
        assert_eq!(marks, gutter_marks(old, new));
        assert_eq!(align_with(old, new, &diff), align(old, new));
        // Each mark starts on the line its change starts on in the diff pane.
        let starts = line_starts(new);
        let mark_lines: Vec<usize> = marks.iter().map(|m| starts.iter().position(|&s| s == m.bytes.start).unwrap()).collect();
        let hunk_lines: Vec<usize> = align(old, new).hunk_lines.iter().map(|&(_, n)| n).collect();
        assert_eq!(mark_lines, hunk_lines);
    }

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
            if let (Some(o), Some(n)) = (o, n)
                && !a.old.is_changed(oi) && !a.new.is_changed(ni)
            {
                assert_eq!(o, n, "unchanged lines out of step");
            }
            oi += usize::from(o.is_some());
            ni += usize::from(n.is_some());
        }
        check_hunk_rows(old, new, &a);
        a
    }

    /// Each hunk row is the first row of a change: there, at least one side
    /// shows a change or padding, and the row above shows unchanged lines.
    fn check_hunk_rows(old: &str, new: &str, a: &Alignment) {
        let changed_rows = |text: &str, side: &Side| -> Vec<bool> {
            let mut line = 0;
            layout(text, side)
                .iter()
                .map(|row| match row {
                    None => true,
                    Some(_) => {
                        line += 1;
                        side.is_changed(line - 1)
                    }
                })
                .collect()
        };
        let (co, cn) = (changed_rows(old, &a.old), changed_rows(new, &a.new));
        let changed = |r: usize| co[r] || cn[r];
        assert!(a.hunk_rows.windows(2).all(|w| w[0] < w[1]), "hunk rows not increasing: {:?}", a.hunk_rows);
        for &r in &a.hunk_rows {
            assert!(changed(r), "hunk row {r} isn't a change for {old:?} / {new:?}");
            assert!(r == 0 || !changed(r - 1), "hunk row {r} isn't the start of a change for {old:?} / {new:?}");
        }
    }

    #[test]
    fn identical() {
        let a = check("a\nb\n", "a\nb\n");
        assert!(a.old.changed.is_empty() && a.new.changed.is_empty());
        assert!(a.old.pads.is_empty() && a.new.pads.is_empty());
        assert!(a.hunk_rows.is_empty());
    }

    #[test]
    fn insertion_pads_old_side() {
        let a = check("a\nc\n", "a\nb1\nb2\nc\n");
        assert_eq!(a.new.changed, vec![1..3]);
        assert!(a.old.changed.is_empty());
        assert_eq!(a.old.pads, vec![Pad { line: 1, rows: 2, above: true }]);
        assert_eq!((a.removed, a.added), (0, 2));
        assert_eq!(a.hunk_rows, vec![1]);
        assert_eq!(a.hunk_lines, vec![(1, 1)]);
    }

    #[test]
    fn hunk_lines_follow_each_side() {
        // Deleting two lines shifts the new side's later lines up by two.
        let a = check("a\nx\ny\nb\nc\nd\n", "a\nb\nc\nD\n");
        assert_eq!(a.hunk_lines, vec![(1, 1), (5, 3)]);
        assert_eq!(a.hunk_lines.len(), a.hunk_rows.len());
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
        assert_eq!(a.hunk_rows, vec![0]);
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
        // 2→2a; 4 removed; 6b, 6c added; 8 removed; 10 added at the end.
        assert_eq!(a.hunk_rows.len(), 5);
        assert_eq!(a.hunk_rows[0], 1);
        assert!(a.removed > 0 && a.added > 0);
    }

    fn marks(old: &str, new: &str) -> Vec<(MarkKind, Range<usize>)> {
        gutter_marks(old, new).into_iter().map(|m| (m.kind, m.bytes)).collect()
    }

    #[test]
    fn marks_added_modified_deleted() {
        use MarkKind::*;
        assert!(marks("a\nb\n", "a\nb\n").is_empty());
        // "x\n" inserted after "a\n": bytes 2..4.
        assert_eq!(marks("a\nb\n", "a\nx\nb\n"), vec![(Added, 2..4)]);
        // "b" changed to "B".
        assert_eq!(marks("a\nb\nc\n", "a\nB\nc\n"), vec![(Modified, 2..4)]);
        // "b" removed: a boundary at the start of "c".
        assert_eq!(marks("a\nb\nc\n", "a\nc\n"), vec![(Deleted, 2..2)]);
        // Two lines replaced by three is one modified run.
        assert_eq!(marks("a\nb\nc\nd\n", "a\nx\ny\nz\nd\n"), vec![(Modified, 2..8)]);
    }

    #[test]
    fn marks_at_the_ends() {
        use MarkKind::*;
        // Removed from the end: a boundary at the end of the text.
        assert_eq!(marks("a\nb\n", "a\n"), vec![(Deleted, 2..2)]);
        assert_eq!(marks("a\nb", "a\n"), vec![(Deleted, 2..2)]);
        // Appended without a final newline: up to the end of the text.
        assert_eq!(marks("a\n", "a\nb"), vec![(Added, 2..3)]);
        // Removed from the start.
        assert_eq!(marks("x\na\n", "a\n"), vec![(Deleted, 0..0)]);
        // A new file is all added; an emptied one is one boundary.
        assert_eq!(marks("", "a\nb\n"), vec![(Added, 0..4)]);
        assert_eq!(marks("a\n", ""), vec![(Deleted, 0..0)]);
        // An added empty line still covers its newline, so it isn't a boundary.
        assert_eq!(marks("a\nb\n", "a\n\nb\n"), vec![(Added, 2..3)]);
    }

    #[test]
    fn step_moves_to_the_next_or_previous_change() {
        let lines = [2, 5, 5, 9];
        assert_eq!(step(&lines, 0, true), Some(2));
        assert_eq!(step(&lines, 2, true), Some(5));
        // From inside a change, down goes to the next one, up to its start.
        assert_eq!(step(&lines, 6, true), Some(9));
        assert_eq!(step(&lines, 6, false), Some(5));
        assert_eq!(step(&lines, 9, true), None);
        assert_eq!(step(&lines, 2, false), None);
        assert_eq!(step(&[], 3, true), None);
    }

    #[test]
    fn marks_several_changes() {
        use MarkKind::*;
        let old = "1\n2\n3\n4\n5\n";
        let new = "1\n2a\n3\n5\n6\n";
        assert_eq!(marks(old, new), vec![(Modified, 2..5), (Deleted, 7..7), (Added, 9..11)]);
    }

    /// The inline ranges of each side, as the text they cover.
    fn inline<'a>(old: &'a str, new: &'a str) -> (Vec<&'a str>, Vec<&'a str>) {
        let a = align(old, new);
        (a.old.inline.iter().map(|r| &old[r.clone()]).collect(), a.new.inline.iter().map(|r| &new[r.clone()]).collect())
    }

    #[test]
    fn inline_marks_the_changed_words() {
        let (o, n) = inline("a\nlet x = foo(1);\nb\n", "a\nlet x = bar(1);\nb\n");
        assert_eq!((o, n), (vec!["foo"], vec!["bar"]));
        // An insertion within a line marks only the new side.
        let (o, n) = inline("call(a, b);\n", "call(a, x, b);\n");
        assert!(o.is_empty());
        assert_eq!(n, vec!["x,"]);
    }

    #[test]
    fn inline_spans_lines_of_one_change() {
        // One line becomes two; the edits are found across the whole change,
        // and each range stays on its line, without the newline.
        let old = "x\ncall(alpha, beta, gamma);\ny\n";
        let new = "x\ncall(alpha, beta,\n     delta);\ny\n";
        let (o, n) = inline(old, new);
        assert_eq!((o, n), (vec!["gamma"], vec!["delta"]));
    }

    #[test]
    fn inline_skips_rewrites_and_pure_adds() {
        // Nothing in common: no inline marks, only the line bands.
        let (o, n) = inline("a\nalpha beta gamma\nb\n", "a\nquite different words\nb\n");
        assert!(o.is_empty() && n.is_empty());
        // Added and removed lines alone have no inline marks.
        assert_eq!(inline("a\nb\n", "a\nx\nb\n"), (vec![], vec![]));
        assert_eq!(inline("a\nx\nb\n", "a\nb\n"), (vec![], vec![]));
    }

    #[test]
    fn inline_ranges_stay_inside_changed_lines() {
        let old = "1\nlet two = 2;\n3\nlet four = 4;\n5\n";
        let new = "1\nlet TWO = 2;\n3\nlet FOUR = 4;\n5\n";
        let a = align(old, new);
        for (text, side) in [(old, &a.old), (new, &a.new)] {
            assert_eq!(side.inline.len(), 2);
            for r in &side.inline {
                let line = text[..r.start].matches('\n').count();
                assert!(side.is_changed(line), "{r:?} outside a changed line");
                assert!(!text[r.clone()].contains('\n'));
            }
        }
    }

    #[test]
    fn inline_keeps_whitespace_only_edits() {
        let (o, n) = inline("a\nlet x = some_value(1, 2);\nb\n", "a\nlet x = some_value(1,  2);\nb\n");
        assert_eq!((o, n), (vec![" "], vec!["  "]));
    }

    #[test]
    fn inline_follows_a_moved_clause() {
        // A clause moved within reflowed prose: the spaces between words must
        // not steer the alignment away from it.
        let old = "x\n- **The readout** is `Describe`: the ground's name and `Contrast × (1 - Hidden)` as a percentage of bare dirt,\n  under the order preview's posture label (in the arriving stance).\ny\n";
        let new = "x\n- **The readout** is `Describe`, under the order preview's posture label (in the arriving stance): the ground's\n  name and how well it conceals him, in words (see \"As built (shape floor)\").\ny\n";
        let (o, n) = inline(old, new);
        assert!(!o.is_empty() && !n.is_empty());
        let clause = "under the order preview's posture label (in the arriving stance)";
        for (text, marks) in [(old, &o), (new, &n)] {
            let at = text.find(clause).unwrap();
            let clause = at..at + clause.len();
            for m in marks {
                let start = m.as_ptr() as usize - text.as_ptr() as usize;
                assert!(start + m.len() <= clause.start || start >= clause.end, "{m:?} marks the moved clause");
            }
        }
    }

    #[test]
    fn inline_marks_changed_indentation() {
        let (o, n) = inline("a\n  foo(1);\nb\n", "a\n      foo(2);\nb\n");
        assert_eq!((o, n), (vec!["  ", "1"], vec!["      ", "2"]));
    }

    #[test]
    fn tokens_split_words_spaces_and_punctuation() {
        let t: Vec<&str> = tokens("let  x_1=é(\n").into_iter().map(|t| t.1).collect();
        assert_eq!(t, vec!["let", "  ", "x_1", "=", "é", "(", "\n"]);
    }

    /// The first display row of each line on one side, and the side's total
    /// rows, given each line's rows and the padding.
    fn starts(lines: usize, rows: &dyn Fn(usize) -> usize, pads: &[Pad]) -> (Vec<usize>, usize) {
        let mut row = 0;
        let mut out = Vec::new();
        for l in 0..lines {
            row += pads.iter().filter(|p| p.line == l && p.above).map(|p| p.rows).sum::<usize>();
            out.push(row);
            row += rows(l);
            row += pads.iter().filter(|p| p.line == l && !p.above).map(|p| p.rows).sum::<usize>();
        }
        (out, row)
    }

    /// With wrapped rows, unchanged pairs start level, both sides end level,
    /// and each change row is where the change starts on a side that has lines in it.
    fn check_wrapped(old: &str, new: &str, old_rows: &dyn Fn(usize) -> usize, new_rows: &dyn Fn(usize) -> usize) -> Layout {
        let a = align(old, new);
        let l = a.layout(old_rows, new_rows);
        let (os, ot) = starts(a.old_lines, old_rows, &l.old);
        let (ns, nt) = starts(a.new_lines, new_rows, &l.new);
        assert_eq!(ot, nt, "sides end on different rows");
        for run in a.runs.iter().filter(|r| !r.changed) {
            for (o, n) in run.old.clone().zip(run.new.clone()) {
                assert_eq!(os[o], ns[n], "unchanged lines {o}/{n} out of step");
            }
        }
        let changes: Vec<_> = a.runs.iter().filter(|r| r.changed).collect();
        assert_eq!(changes.len(), l.hunk_rows.len());
        for (run, &row) in changes.iter().zip(&l.hunk_rows) {
            if !run.old.is_empty() {
                assert_eq!(os[run.old.start], row);
            }
            if !run.new.is_empty() {
                assert_eq!(ns[run.new.start], row);
            }
        }
        l
    }

    #[test]
    fn wrapped_changes_pad_by_rows() {
        // "long" wraps to 3 rows on the old side; its replacement to 1.
        let old = "a\nlong\nb\n";
        let new = "a\nshort\nb\n";
        let l = check_wrapped(old, new, &|l| if l == 1 { 3 } else { 1 }, &|_| 1);
        assert_eq!(l.new, vec![Pad { line: 2, rows: 2, above: true }]);
        assert!(l.old.is_empty());
        assert_eq!(l.hunk_rows, vec![1]);
    }

    #[test]
    fn wrapped_unchanged_lines_that_wrap_differently_are_padded() {
        // The same line can wrap differently when the panes differ in width.
        let text = "a\nb\nc\n";
        let l = check_wrapped(text, text, &|l| if l == 1 { 2 } else { 1 }, &|_| 1);
        assert_eq!(l.new, vec![Pad { line: 1, rows: 1, above: false }]);
    }

    #[test]
    fn wrapped_change_rows_follow_the_rows_above() {
        let old = "p1\nx\np2\np3\ny\n";
        let new = "p1\nX\nnew\np2\np3\nY\n";
        // Every old line wraps to 2 rows, every new one to 1 or 3.
        let l = check_wrapped(old, new, &|_| 2, &|l| if l % 2 == 0 { 3 } else { 1 });
        assert_eq!(l.hunk_rows.len(), 2);
        assert_eq!(l.hunk_rows[0], 3);
        // Unwrapped, the layout is the one `align` keeps.
        let a = align(old, new);
        let flat = a.layout(|_| 1, |_| 1);
        assert_eq!((flat.old, flat.new, flat.hunk_rows), (a.old.pads.clone(), a.new.pads.clone(), a.hunk_rows.clone()));
    }

    #[test]
    fn wrapped_layout_at_the_ends() {
        check_wrapped("a", "a\nb\nc", &|_| 2, &|_| 1);
        check_wrapped("a\nb\n", "a\nb", &|l| l + 1, &|_| 2);
        check_wrapped("", "x\ny\n", &|_| 1, &|_| 4);
        check_wrapped("x\ny\n", "", &|_| 3, &|_| 1);
    }

    #[test]
    fn rows_and_lines_follow_the_padding() {
        // Old side of an insertion: 2 rows above line 1.
        let a = check("a\nc\n", "a\nb1\nb2\nc\n");
        let old = &a.old;
        assert_eq!([0, 1, 2].map(|l| old.display_row(l)), [0, 3, 4]);
        // Padding rows map to the line above them.
        assert_eq!([0, 1, 2, 3, 4].map(|r| old.line_at_row(r)), [0, 0, 0, 1, 2]);
        // The new side has no padding.
        assert_eq!(a.new.display_row(2), 2);
        assert_eq!(a.new.line_at_row(2), 2);
        // Padding below the last line.
        let a = check("a", "a\nb\nc");
        assert_eq!(a.old.display_row(0), 0);
        assert_eq!([0, 1, 2].map(|r| a.old.line_at_row(r)), [0, 0, 0]);
        // Padding above the first line.
        let a = check("b\n", "a\nb\n");
        assert_eq!(a.old.display_row(0), 1);
        assert_eq!([0, 1].map(|r| a.old.line_at_row(r)), [0, 0]);
        // Every line round-trips.
        let a = check("1\n2\n3\n4\n5\n", "1\nx\ny\n3\n5\nz\n");
        for side in [&a.old, &a.new] {
            for line in 0..6 {
                assert_eq!(side.line_at_row(side.display_row(line)), line);
            }
        }
    }

    #[test]
    fn is_changed_lookup() {
        let s = Side { changed: vec![2..4, 7..8], pads: vec![], inline: vec![] };
        let hits: Vec<_> = (0..10).filter(|&l| s.is_changed(l)).collect();
        assert_eq!(hits, vec![2, 3, 7]);
    }
}
