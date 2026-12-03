//! Matching a typed query against file names, for quick open. No GPUI dependency.
//!
//! The query's characters must appear in the file name in order, ignoring
//! case, as in IntelliJ's Go to File: `ammu` and `StAm` both find
//! `StrategyAmmunition.cpp`. Matches at the start of the name, at the start
//! of a word (after `_`, `-`, `.` or a space, or at an upper-case letter after
//! a lower-case one) and runs of adjacent characters score higher; skipped
//! characters cost a little. With a `/` in the query, the part before the last
//! one must match the file's directory the same way (`src/view` finds
//! `src/viewer.rs` but not `tests/viewer.rs`).

use std::cmp::Reverse;
use std::ops::Range;

/// One matching path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// Index into the searched paths.
    pub index: usize,
    pub score: i32,
    /// Byte ranges of the matched characters in the file name (the part of
    /// the path after its last `/`), adjacent ones merged.
    pub name_ranges: Vec<Range<usize>>,
}

/// Each matched character.
const MATCH: i32 = 16;
/// A match on the name's first character.
const FIRST: i32 = 32;
/// A match at the start of a word.
const WORD_START: i32 = 24;
/// A match right after the previous one.
const ADJACENT: i32 = 16;
/// Skipping characters between two matches: this much, plus one per skipped
/// character, up to `GAP_MAX` in all.
const GAP: i32 = 4;
const GAP_MAX: i32 = 16;
/// The query is the whole name, or the name without its extension.
const WHOLE_NAME: i32 = 100;
/// Longest name scored character by character; longer ones match greedily.
const MAX_SCORED: usize = 256;

/// The paths whose file names match `query`, best first. Ties go to the
/// shorter name, then the shorter path, then the path in byte order. Spaces
/// in the query are ignored; an empty query matches nothing.
pub fn search(paths: &[String], query: &str) -> Vec<Match> {
    let query: String = query.chars().filter(|c| !c.is_whitespace()).collect();
    let (dir_query, name_query) = match query.rsplit_once('/') {
        Some((dir, name)) => (lower(dir), lower(name)),
        None => (Vec::new(), lower(&query)),
    };
    if dir_query.is_empty() && name_query.is_empty() {
        return Vec::new();
    }
    let mut matches: Vec<Match> = paths
        .iter()
        .enumerate()
        .filter_map(|(index, path)| {
            let (dir, name) = split(path);
            let (name_score, name_ranges) = score(name, &name_query)?;
            let dir_score = if dir_query.is_empty() { 0 } else { score(dir, &dir_query)?.0 };
            Some(Match { index, score: name_score + dir_score / 4, name_ranges })
        })
        .collect();
    matches.sort_by_cached_key(|m| {
        let path = &paths[m.index];
        (Reverse(m.score), split(path).1.len(), path.len(), path.clone())
    });
    matches
}

/// The names that match `query`, best first, scored as file names are (a
/// `/` is just a character here). Ties go to the shorter name, then the
/// earlier one. `name_ranges` are byte ranges in the whole name.
pub fn search_names<S: AsRef<str>>(names: &[S], query: &str) -> Vec<Match> {
    let query: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).map(fold).collect();
    if query.is_empty() {
        return Vec::new();
    }
    let mut matches: Vec<Match> = names
        .iter()
        .enumerate()
        .filter_map(|(index, name)| {
            let (score, name_ranges) = score(name.as_ref(), &query)?;
            Some(Match { index, score, name_ranges })
        })
        .collect();
    matches.sort_by_key(|m| (Reverse(m.score), names[m.index].as_ref().len(), m.index));
    matches
}

/// A path's directory (empty at the top) and file name.
pub fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn lower(s: &str) -> Vec<char> {
    s.chars().map(fold).collect()
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Score `text` against a lower-cased `query`; `None` if the query's
/// characters don't all appear in it in order. Also returns the byte ranges
/// of the matched characters.
fn score(text: &str, query: &[char]) -> Option<(i32, Vec<Range<usize>>)> {
    if query.is_empty() {
        return Some((0, Vec::new()));
    }
    // Most names don't match at all: reject them without allocating.
    let mut rest = query.iter().peekable();
    for c in text.chars() {
        if rest.peek().is_some_and(|q| **q == fold(c)) {
            rest.next();
        }
    }
    if rest.peek().is_some() {
        return None;
    }

    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let positions = if chars.len() > MAX_SCORED { greedy(&chars, query) } else { best(&chars, query) };
    let mut total = 0;
    for (i, &j) in positions.iter().enumerate() {
        total += char_score(&chars, j);
        if i > 0 {
            total += link(positions[i - 1], j);
        }
    }
    let stem = text.rsplit_once('.').map_or(text, |(stem, _)| stem);
    if lower(text) == query || (!stem.is_empty() && lower(stem) == query) {
        total += WHOLE_NAME;
    }
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for j in positions {
        let (at, c) = chars[j];
        match ranges.last_mut() {
            Some(last) if last.end == at => last.end = at + c.len_utf8(),
            _ => ranges.push(at..at + c.len_utf8()),
        }
    }
    Some((total, ranges))
}

/// What matching character `j` is worth on its own.
fn char_score(chars: &[(usize, char)], j: usize) -> i32 {
    if j == 0 {
        return MATCH + FIRST;
    }
    let (prev, c) = (chars[j - 1].1, chars[j].1);
    let word_start = !prev.is_alphanumeric() || (prev.is_lowercase() && c.is_uppercase()) || (!prev.is_numeric() && c.is_numeric());
    MATCH + if word_start { WORD_START } else { 0 }
}

/// What it is worth to match character `j` right after character `k`.
fn link(k: usize, j: usize) -> i32 {
    let skipped = (j - k - 1) as i32;
    if skipped == 0 { ADJACENT } else { -(GAP + skipped).min(GAP_MAX) }
}

/// The character positions that match `query` with the highest score.
/// `best[i][j]` is the best score with query character `i` on text character `j`.
fn best(chars: &[(usize, char)], query: &[char]) -> Vec<usize> {
    let (n, m) = (chars.len(), query.len());
    let lowered: Vec<char> = chars.iter().map(|&(_, c)| fold(c)).collect();
    let mut best = vec![vec![None::<i32>; n]; m];
    let mut from = vec![vec![0usize; n]; m];
    for i in 0..m {
        for j in i..n {
            if lowered[j] != query[i] {
                continue;
            }
            let here = char_score(chars, j);
            if i == 0 {
                best[0][j] = Some(here);
                continue;
            }
            let prev = (i - 1..j).filter_map(|k| best[i - 1][k].map(|s| (s + link(k, j), k))).max_by_key(|&(s, k)| (s, Reverse(k)));
            if let Some((s, k)) = prev {
                best[i][j] = Some(s + here);
                from[i][j] = k;
            }
        }
    }
    // The pre-check found a match, so the last row has a score somewhere.
    let mut j = (0..n).filter(|&j| best[m - 1][j].is_some()).max_by_key(|&j| (best[m - 1][j], Reverse(j))).unwrap_or(0);
    let mut positions = vec![0; m];
    for i in (0..m).rev() {
        positions[i] = j;
        j = from[i][j];
    }
    positions
}

/// The first position of each query character in turn, for very long names.
fn greedy(chars: &[(usize, char)], query: &[char]) -> Vec<usize> {
    let mut positions = Vec::with_capacity(query.len());
    let mut j = 0;
    for &q in query {
        while fold(chars[j].1) != q {
            j += 1;
        }
        positions.push(j);
        j += 1;
    }
    positions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// The matching paths, best first.
    fn found(list: &[&str], query: &str) -> Vec<String> {
        let paths = paths(list);
        search(&paths, query).into_iter().map(|m| paths[m.index].clone()).collect()
    }

    /// The matched characters of the one path, as the substrings they cover.
    fn marked(path: &str, query: &str) -> Vec<String> {
        let paths = paths(&[path]);
        let m = search(&paths, query);
        assert_eq!(m.len(), 1, "{path} should match {query}");
        let name = split(path).1;
        m[0].name_ranges.iter().map(|r| name[r.clone()].to_string()).collect()
    }

    #[test]
    fn characters_in_order_ignoring_case() {
        let list = ["Source/StrategyAmmunition.cpp", "Source/StrategyAmmunition.h", "Source/Ammo.cpp", "README.md"];
        assert_eq!(found(&list, "ammu"), ["Source/StrategyAmmunition.h", "Source/StrategyAmmunition.cpp"]);
        assert_eq!(found(&list, "AMMU").len(), 2);
        assert!(found(&list, "umma").is_empty());
        assert!(found(&list, "").is_empty());
        assert!(found(&list, "   ").is_empty());
    }

    #[test]
    fn only_the_file_name_is_matched() {
        // `src` is in the directory, not the name.
        assert!(found(&["src/main.rs"], "srcmain").is_empty());
        assert_eq!(found(&["src/main.rs"], "main"), ["src/main.rs"]);
    }

    #[test]
    fn word_starts_and_humps() {
        assert_eq!(marked("StrategyAmmunition.cpp", "sam"), ["S", "Am"]);
        assert_eq!(marked("strategy_ammunition.cpp", "sam"), ["s", "am"]);
        assert_eq!(marked("StrategyAmmunition.cpp", "ammu"), ["Ammu"]);
        // Humps beat a scattered match earlier in the name.
        assert_eq!(found(&["a/xsxaxmx.rs", "b/StrategyAmmunition.rs"], "sam"), ["b/StrategyAmmunition.rs", "a/xsxaxmx.rs"]);
    }

    #[test]
    fn whole_names_and_prefixes_first() {
        let list = ["a/mainframe_view.rs", "b/domain.rs", "c/main.rs", "d/main_test.rs"];
        assert_eq!(found(&list, "main"), ["c/main.rs", "d/main_test.rs", "a/mainframe_view.rs", "b/domain.rs"]);
        assert_eq!(found(&["x/viewer.rs", "y/view.rs"], "view.rs"), ["y/view.rs", "x/viewer.rs"]);
    }

    #[test]
    fn ties_go_to_shorter_names_then_paths() {
        let list = ["deep/down/lib.rs", "lib.rs", "a/lib.rs"];
        assert_eq!(found(&list, "lib"), ["lib.rs", "a/lib.rs", "deep/down/lib.rs"]);
    }

    #[test]
    fn a_slash_matches_the_directory_too() {
        let list = ["src/viewer.rs", "tests/viewer.rs", "src/vi.rs"];
        assert_eq!(found(&list, "src/view"), ["src/viewer.rs"]);
        assert_eq!(found(&list, "tst/v"), ["tests/viewer.rs"]);
        // Only a directory: every file under a matching one.
        assert_eq!(found(&list, "tests/"), ["tests/viewer.rs"]);
        // A top-level file has an empty directory.
        assert!(found(&["main.rs"], "src/main").is_empty());
    }

    #[test]
    fn ranges_are_bytes_and_merged() {
        assert_eq!(marked("über_näme.rs", "näm"), ["näm"]);
        let paths = paths(&["über_näme.rs"]);
        assert_eq!(search(&paths, "näm")[0].name_ranges, vec![6..10]);
        assert_eq!(marked("main.rs", "mn"), ["m", "n"]);
        assert_eq!(marked("main.rs", "mai"), ["mai"]);
    }

    #[test]
    fn very_long_names_still_match() {
        let name = format!("{}end.rs", "x".repeat(MAX_SCORED + 10));
        let paths = paths(&[&name]);
        assert_eq!(search(&paths, "end").len(), 1);
        assert!(search(&paths, "dne").is_empty());
    }

    #[test]
    fn names_match_whole() {
        let names = ["open_file", "show_file", "fn", "Part one / two", "OpenFile"];
        let found: Vec<&str> = search_names(&names, "of").into_iter().map(|m| names[m.index]).collect();
        assert_eq!(found, ["OpenFile", "open_file", "show_file"]);
        // A `/` is part of the name, not a directory.
        assert_eq!(search_names(&names, "one/").len(), 1);
        assert_eq!(search_names(&names, "sf")[0].name_ranges, vec![0..1, 5..6]);
        assert!(search_names(&names, " ").is_empty());
    }
}
