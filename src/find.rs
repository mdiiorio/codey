//! Find in Files (⇧⌘F): the lines of the listed files that contain a piece
//! of text, ignoring ASCII case. No GPUI dependency.
//!
//! Files are read from disk on each search, on several threads, so there is
//! nothing to keep up to date; a search can be cancelled through its flag.

use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::index;

/// Larger files are left out: generated code and data, mostly.
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// The search stops once it has found this many lines.
pub const MAX_MATCHES: usize = 1000;

/// A line shown longer than this is cut, around its first match.
const MAX_LINE_CHARS: usize = 300;

/// One line that contains the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineMatch {
    /// Index into the files searched.
    pub file: usize,
    /// 0-based.
    pub line: u32,
    /// The line as shown: leading whitespace trimmed, cut if very long.
    pub text: String,
    /// Byte ranges of the matches in `text`.
    pub ranges: Vec<Range<usize>>,
}

/// What a search found.
#[derive(Debug, Default)]
pub struct Found {
    pub matches: Vec<LineMatch>,
    /// It stopped at `MAX_MATCHES`.
    pub truncated: bool,
}

/// The lines of `files` (relative to `root`) that contain `query`, in file
/// then line order. Unreadable, binary and very large files are left out.
/// Returns early, with what it has, once `cancel` is set.
pub fn search(root: &Path, files: &[String], query: &str, cancel: &AtomicBool) -> Found {
    if query.is_empty() {
        return Found::default();
    }
    let needle = query.as_bytes().to_ascii_lowercase();
    let count = AtomicUsize::new(0);
    let indexes: Vec<usize> = (0..files.len()).collect();
    let mut per_file = index::parallel(&indexes, |&i| {
        if cancel.load(Ordering::Relaxed) || count.load(Ordering::Relaxed) >= MAX_MATCHES {
            return None;
        }
        let found = search_file(&root.join(&files[i]), i, &needle)?;
        count.fetch_add(found.len(), Ordering::Relaxed);
        Some(found)
    });
    per_file.sort_by_key(|found| found[0].file);
    let mut matches: Vec<LineMatch> = per_file.into_iter().flatten().collect();
    let truncated = matches.len() >= MAX_MATCHES;
    matches.truncate(MAX_MATCHES);
    Found { matches, truncated }
}

/// The matching lines of one file, `None` if there are none.
fn search_file(path: &Path, file: usize, needle: &[u8]) -> Option<Vec<LineMatch>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    search_bytes(&bytes, file, needle)
}

/// The matching lines of `bytes`; `needle` is lowercase.
fn search_bytes(bytes: &[u8], file: usize, needle: &[u8]) -> Option<Vec<LineMatch>> {
    // Binary, as git decides: a NUL in the first 8000 bytes.
    if bytes[..bytes.len().min(8000)].contains(&0) {
        return None;
    }
    let lower = bytes.to_ascii_lowercase();
    let finder = memchr::memmem::Finder::new(needle);
    let mut out = Vec::new();
    let mut line = 0u32;
    let mut line_start = 0;
    let mut counted_to = 0;
    let mut at = 0;
    while let Some(found) = finder.find(&lower[at..]) {
        let start = at + found;
        // Count the lines up to this match.
        let newlines = memchr::memchr_iter(b'\n', &lower[counted_to..start]);
        for nl in newlines {
            line += 1;
            line_start = counted_to + nl + 1;
        }
        let line_end = memchr::memchr(b'\n', &lower[start..]).map_or(lower.len(), |n| start + n);
        // Every match on the line.
        let mut ranges = Vec::new();
        let mut from = start;
        while let Some(n) = finder.find(&lower[from..line_end]) {
            let s = from + n;
            ranges.push(s - line_start..s - line_start + needle.len());
            from = s + needle.len().max(1);
        }
        out.push(shown_line(&bytes[line_start..line_end], file, line, ranges));
        line += 1;
        line_start = line_end + 1;
        counted_to = line_start.min(lower.len());
        at = counted_to;
        if at >= lower.len() || out.len() >= MAX_MATCHES {
            break;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The line as listed: decoded, trimmed, its ranges moved to match.
fn shown_line(raw: &[u8], file: usize, line: u32, ranges: Vec<Range<usize>>) -> LineMatch {
    let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
    // Trim leading whitespace, and cut a long line before its first match.
    let indent = raw.iter().take_while(|b| b.is_ascii_whitespace()).count();
    let first = ranges.first().map_or(0, |r| r.start);
    let mut from = indent.min(first);
    if raw.len() - from > MAX_LINE_CHARS && first > MAX_LINE_CHARS / 3 {
        from = first - MAX_LINE_CHARS / 3;
    }
    let to = raw.len().min(from + MAX_LINE_CHARS);
    // Whole characters only: step off UTF-8 continuation bytes.
    let is_start = |i: usize| i >= raw.len() || (raw[i] & 0xC0) != 0x80;
    while !is_start(from) {
        from += 1;
    }
    let mut to = to;
    while !is_start(to) {
        to -= 1;
    }
    let text = String::from_utf8_lossy(&raw[from..to]).into_owned();
    let lossless = text.len() == to - from;
    let ranges = if lossless {
        ranges
            .into_iter()
            .filter(|r| r.start >= from && r.end <= to)
            .map(|r| r.start - from..r.end - from)
            .filter(|r| text.is_char_boundary(r.start) && text.is_char_boundary(r.end))
            .collect()
    } else {
        Vec::new()
    };
    LineMatch { file, line, text, ranges }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str, query: &str) -> Vec<(u32, String, Vec<Range<usize>>)> {
        search_bytes(text.as_bytes(), 0, query.to_ascii_lowercase().as_bytes())
            .unwrap_or_default()
            .into_iter()
            .map(|m| (m.line, m.text, m.ranges))
            .collect()
    }

    #[test]
    fn finds_lines_ignoring_case() {
        let text = "fn main() {\n    let bOutMustBeMapped = false;\n}\nboutmu boutmu\n";
        assert_eq!(
            lines(text, "boutmu"),
            vec![(1, "let bOutMustBeMapped = false;".into(), vec![4..10]), (3, "boutmu boutmu".into(), vec![0..6, 7..13]),]
        );
    }

    #[test]
    fn first_and_last_lines_without_newline() {
        assert_eq!(lines("abc", "b"), vec![(0, "abc".into(), vec![1..2])]);
        assert_eq!(lines("x\r\ny\r\nabc", "c"), vec![(2, "abc".into(), vec![2..3])]);
        assert!(lines("abc\n", "z").is_empty());
    }

    #[test]
    fn skips_binary() {
        assert!(search_bytes(b"abc\0def", 0, b"abc").is_none());
    }

    #[test]
    fn long_lines_are_cut_around_the_match() {
        let text = format!("{}needle{}", "x".repeat(1000), "y".repeat(1000));
        let found = lines(&text, "needle");
        let (_, shown, ranges) = &found[0];
        assert_eq!(shown.len(), MAX_LINE_CHARS);
        assert_eq!(&shown[ranges[0].clone()], "needle");
    }

    #[test]
    fn non_ascii_lines() {
        let found = lines("  größe = needle ✓\n", "needle");
        let (_, shown, ranges) = &found[0];
        assert_eq!(&shown[ranges[0].clone()], "needle");
    }

    /// `cargo test --release find::tests::large_repository -- --ignored --nocapture`,
    /// with `CODEY_INDEX_DIR` set to a repository to time.
    #[test]
    #[ignore]
    fn large_repository() {
        let Ok(dir) = std::env::var("CODEY_INDEX_DIR") else { return };
        let dir = Path::new(&dir);
        let listing = crate::dir::list(dir).unwrap();
        let files = crate::dir::file_paths(&listing.nodes);
        for query in ["boutmustbemapped", "tick", "zzzqqq"] {
            let start = std::time::Instant::now();
            let found = search(dir, &files, query, &AtomicBool::new(false));
            eprintln!(
                "{query}: {} files, {} matches (truncated {}) in {:?}",
                files.len(),
                found.matches.len(),
                found.truncated,
                start.elapsed()
            );
        }
    }

    #[test]
    fn searches_files_in_order() {
        let dir = std::env::temp_dir().join(format!("codey-find-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "one\ntwo needle\n").unwrap();
        std::fs::write(dir.join("b.txt"), "needle\n").unwrap();
        std::fs::write(dir.join("c.bin"), b"needle\0").unwrap();
        let files: Vec<String> = ["b.txt", "missing", "a.txt", "c.bin"].iter().map(|s| s.to_string()).collect();
        let found = search(&dir, &files, "NEEDLE", &AtomicBool::new(false));
        let got: Vec<(usize, u32)> = found.matches.iter().map(|m| (m.file, m.line)).collect();
        assert_eq!(got, vec![(0, 0), (2, 1)]);
        assert!(!found.truncated);
        assert!(search(&dir, &files, "needle", &AtomicBool::new(true)).matches.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
