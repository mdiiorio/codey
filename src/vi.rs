//! vi motions over text. No GPUI dependency.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Blank,
    /// Letters, digits and `_`.
    Word,
    /// Any other non-blank character.
    Punct,
}

fn class(c: char, big: bool) -> Class {
    if c.is_whitespace() {
        Class::Blank
    } else if big || c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

/// vi `w` (or `W` when `big`): how many characters to move forward from the
/// cursor to the start of the next word.
///
/// `chars` runs from the character under the cursor to the end of the text.
/// A word is a run of letters, digits and `_`, or a run of other non-blank
/// characters; with `big`, any run of non-blank characters. An empty line
/// counts as a word. With no next word, the cursor moves to the last character.
pub fn next_word_start(chars: impl IntoIterator<Item = char>, big: bool) -> usize {
    let mut chars = chars.into_iter().enumerate().peekable();
    let Some((_, first)) = chars.next() else { return 0 };
    let mut last = 0;

    // Skip the rest of the word under the cursor.
    let start = class(first, big);
    if start != Class::Blank {
        while let Some(&(i, c)) = chars.peek() {
            if class(c, big) != start {
                break;
            }
            last = i;
            chars.next();
        }
    }

    // Skip blanks, stopping at an empty line (a newline right after another).
    let mut prev = if start == Class::Blank { first } else { '\0' };
    for (i, c) in chars {
        if class(c, big) != Class::Blank {
            return i;
        }
        if c == '\n' && prev == '\n' {
            return i;
        }
        prev = c;
        last = i;
    }
    last
}

/// vi `b` (or `B` when `big`): how many characters to move back from the
/// cursor to the start of the word it is in, or of the word before if it is
/// at a word's start already.
///
/// `before` runs backwards from the character before the cursor to the start
/// of the text. Words are `w`'s; an empty line counts as one, and a line of
/// blanks doesn't. With no word before, the cursor moves to the start of the text.
pub fn previous_word_start(before: impl IntoIterator<Item = char>, big: bool) -> usize {
    let mut chars = before.into_iter().peekable();
    let mut steps = 0;
    // Skip blanks, stopping at an empty line: a newline with another newline
    // (or the start of the text) before it.
    let word = loop {
        let Some(c) = chars.next() else { return steps };
        steps += 1;
        if class(c, big) != Class::Blank {
            break class(c, big);
        }
        if c == '\n' && chars.peek().is_none_or(|&p| p == '\n') {
            return steps;
        }
    };
    // Back to the start of that word.
    while chars.next_if(|&c| class(c, big) == word).is_some() {
        steps += 1;
    }
    steps
}

/// Whether a cursor between `prev` and `at` (the characters before and under
/// it; `None` at either end of the text) is past the end of its line and
/// should step back one character. As in vi's normal mode, the cursor rests on
/// a line's last character, never after it. An empty line keeps it on its
/// newline. Apply repeatedly: from the empty line after a final newline the
/// cursor steps onto that newline, then onto the last character before it.
pub fn past_line_end(prev: Option<char>, at: Option<char>) -> bool {
    match (prev, at) {
        (Some(_), None) => true,
        (Some(p), Some('\n')) => p != '\n',
        _ => false,
    }
}

/// The character column vertical movement lands on in a line of `len`
/// characters (newline excluded), aiming for `goal`: as close as the line
/// allows without going past its last character.
pub fn vertical_column(goal: usize, len: usize) -> usize {
    goal.min(len.saturating_sub(1))
}

/// Whether `c` is part of a keyword, as vi's `*` takes it: a letter, a digit or `_`.
fn is_keyword(c: char) -> bool {
    class(c, false) == Class::Word
}

/// vi `*` and `#`: the keyword under the cursor or, when the cursor isn't on
/// one, the first one after it on the line, as a byte range in `line`. `at`
/// is the cursor's byte offset in `line`. `None` when the rest of the line
/// has no keyword.
pub fn keyword_at(line: &str, at: usize) -> Option<std::ops::Range<usize>> {
    let at = at.min(line.len());
    let start = if line[at..].chars().next().is_some_and(is_keyword) {
        // Back to the start of the keyword the cursor is on.
        line[..at].char_indices().rev().take_while(|&(_, c)| is_keyword(c)).last().map_or(at, |(i, _)| i)
    } else {
        at + line[at..].find(is_keyword)?
    };
    let end = line[start..].find(|c| !is_keyword(c)).map_or(line.len(), |i| start + i);
    (end > start).then_some(start..end)
}

/// What n and N look for: the keyword `*` or `#` took, or the text typed
/// into find.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    pub text: String,
    /// Only where no letter, digit or `_` touches it on either side (`*`).
    pub whole_word: bool,
    /// ASCII letters match either case (find's default).
    pub ignore_case: bool,
}

/// Every place `pattern` occurs in `text`, as byte ranges in order, not
/// overlapping. An empty pattern matches nowhere.
pub fn find_all(text: &str, pattern: &Pattern) -> Vec<std::ops::Range<usize>> {
    if pattern.text.is_empty() {
        return Vec::new();
    }
    // ASCII case folding keeps every byte offset where it was.
    let (hay, needle) = if pattern.ignore_case {
        (std::borrow::Cow::Owned(text.to_ascii_lowercase()), pattern.text.to_ascii_lowercase())
    } else {
        (std::borrow::Cow::Borrowed(text), pattern.text.clone())
    };
    hay.match_indices(needle.as_str())
        .map(|(i, m)| i..i + m.len())
        .filter(|r| {
            !pattern.whole_word
                || (!text[..r.start].chars().next_back().is_some_and(is_keyword)
                    && !text[r.end..].chars().next().is_some_and(is_keyword))
        })
        .collect()
}

/// vi `n` (`forward`) or `N`: the index in `matches` (sorted, as `find_all`
/// gives them) of the first match starting after `at`, or the last starting
/// before it, wrapping around the end of the text. `None` without matches.
pub fn step_match(matches: &[std::ops::Range<usize>], at: usize, forward: bool) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let after = matches.partition_point(|m| m.start <= at);
    let before = matches.partition_point(|m| m.start < at);
    Some(if forward {
        if after == matches.len() { 0 } else { after }
    } else if before == 0 {
        matches.len() - 1
    } else {
        before - 1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Apply `w` (or `W`) repeatedly from the start of `text`, returning each
    /// stop as a char index.
    fn stops(text: &str, big: bool) -> Vec<usize> {
        let chars: Vec<char> = text.chars().collect();
        let mut at = 0;
        let mut out = Vec::new();
        loop {
            let next = at + next_word_start(chars[at..].iter().copied(), big);
            if next == at {
                return out;
            }
            out.push(next);
            at = next;
        }
    }

    #[test]
    fn word_and_punctuation_runs() {
        // foo.bar(baz) qux
        // 0  34  78  11 13
        assert_eq!(stops("foo.bar(baz) qux", false), vec![3, 4, 7, 8, 11, 13, 15]);
    }

    #[test]
    fn big_words_are_blank_separated() {
        assert_eq!(stops("foo.bar(baz) qux", true), vec![13, 15]);
    }

    #[test]
    fn crosses_lines_and_indentation() {
        let text = "fn a() {\n    let x = 1;\n}";
        let s = stops(text, false);
        // `()` is one punctuation word, as in vi.
        assert_eq!(s[..5], [3, 4, 7, 13, 17]); // a () { let x
        assert_eq!(text.chars().nth(13), Some('l'));
    }

    #[test]
    fn empty_line_is_a_word() {
        // "foo", empty line at 4, "bar" at 5.
        assert_eq!(stops("foo\n\nbar", false), vec![4, 5, 7]);
        // Two empty lines in a row: stop at each.
        assert_eq!(stops("a\n\n\nb", false), vec![2, 3, 4]);
    }

    #[test]
    fn blank_only_line_is_skipped() {
        assert_eq!(stops("foo\n  \nbar", false), vec![7, 9]);
    }

    /// Apply `b` (or `B`) repeatedly from the end of `text`, returning each
    /// stop as a char index.
    fn back_stops(text: &str, big: bool) -> Vec<usize> {
        let chars: Vec<char> = text.chars().collect();
        let mut at = chars.len();
        let mut out = Vec::new();
        while at > 0 {
            at -= previous_word_start(chars[..at].iter().rev().copied(), big);
            out.push(at);
        }
        out
    }

    #[test]
    fn back_by_words_and_punctuation() {
        // foo.bar(baz) qux
        // 0  34  78  11 13
        assert_eq!(back_stops("foo.bar(baz) qux", false), vec![13, 11, 8, 7, 4, 3, 0]);
        assert_eq!(back_stops("foo.bar(baz) qux", true), vec![13, 0]);
    }

    #[test]
    fn back_from_inside_a_word_goes_to_its_start() {
        // The cursor on the `a` of "bar": back to its `b`, then to "foo".
        let before: Vec<char> = "foo b".chars().rev().collect();
        assert_eq!(previous_word_start(before.iter().copied(), false), 1);
        let before: Vec<char> = "foo ".chars().rev().collect();
        assert_eq!(previous_word_start(before.iter().copied(), false), 4);
    }

    #[test]
    fn back_across_lines() {
        // `}` at 24, `;` 22, `1` 21, `=` 19, `x` 17, `let` 13, then `{ () a fn`.
        let text = "fn a() {\n    let x = 1;\n}";
        assert_eq!(back_stops(text, false), vec![24, 22, 21, 19, 17, 13, 7, 4, 3, 0]);
    }

    #[test]
    fn back_stops_at_empty_lines_not_blank_ones() {
        assert_eq!(back_stops("foo\n\nbar", false), vec![5, 4, 0]);
        assert_eq!(back_stops("a\n\n\nb", false), vec![4, 3, 2, 0]);
        assert_eq!(back_stops("foo\n  \nbar", false), vec![7, 0]);
        // An empty first line.
        assert_eq!(back_stops("\nb", false), vec![1, 0]);
    }

    #[test]
    fn back_with_nothing_before_goes_to_the_start() {
        assert_eq!(previous_word_start("".chars(), false), 0);
        assert_eq!(previous_word_start("   ".chars(), false), 3);
        assert_eq!(back_stops("ünï-x", false), vec![4, 3, 0]);
    }

    #[test]
    fn last_word_goes_to_last_char() {
        assert_eq!(next_word_start("abc".chars(), false), 2);
        assert_eq!(next_word_start("abc  ".chars(), false), 4);
        assert_eq!(next_word_start("".chars(), false), 0);
        assert_eq!(next_word_start("x".chars(), false), 0);
    }

    #[test]
    fn from_blank_goes_to_next_word() {
        assert_eq!(next_word_start("   x".chars(), false), 3);
    }

    #[test]
    fn underscores_and_unicode_are_word_chars() {
        assert_eq!(stops("snake_case ünï-x", false), vec![11, 14, 15]);
    }

    /// Where the cursor comes to rest, stepping back from `at` in `text`.
    fn rest(text: &str, mut at: usize) -> usize {
        loop {
            let prev = text[..at].chars().next_back();
            if !past_line_end(prev, text[at..].chars().next()) {
                return at;
            }
            at -= prev.unwrap().len_utf8();
        }
    }

    #[test]
    fn cursor_rests_on_the_last_character() {
        // Mid-line and on a line's last character: stays.
        assert_eq!(rest("abc\n", 1), 1);
        assert_eq!(rest("abc\n", 2), 2);
        // On the newline after "abc": back onto "c".
        assert_eq!(rest("abc\ndef", 3), 2);
        // Past the end without a final newline.
        assert_eq!(rest("abc", 3), 2);
        // The empty line after a final newline: back onto "c".
        assert_eq!(rest("abc\n", 4), 2);
        // Empty lines keep the cursor on their newline.
        assert_eq!(rest("a\n\nb", 2), 2);
        assert_eq!(rest("\nb", 0), 0);
        assert_eq!(rest("a\n\n", 3), 2);
        // Multibyte characters step back whole.
        assert_eq!(rest("aé\n", 3), 1);
        assert_eq!(rest("", 0), 0);
    }

    #[test]
    fn vertical_moves_keep_within_the_line() {
        assert_eq!(vertical_column(5, 10), 5);
        assert_eq!(vertical_column(5, 3), 2);
        assert_eq!(vertical_column(5, 0), 0);
        assert_eq!(vertical_column(0, 0), 0);
    }
    #[test]
    fn keyword_under_or_after_the_cursor() {
        let line = "    foo.bar_2(x) ;";
        assert_eq!(keyword_at(line, 5), Some(4..7)); // inside `foo`
        assert_eq!(keyword_at(line, 4), Some(4..7)); // at its start
        assert_eq!(keyword_at(line, 0), Some(4..7)); // before it
        assert_eq!(keyword_at(line, 7), Some(8..13)); // on `.`: the next one
        assert_eq!(keyword_at(line, 12), Some(8..13)); // on its last character
        assert_eq!(keyword_at(line, 16), None); // nothing after `)`
        assert_eq!(keyword_at("", 0), None);
        assert_eq!(keyword_at("héllo wörld", 8), Some(7..13));
    }

    fn pattern(text: &str, whole_word: bool, ignore_case: bool) -> Pattern {
        Pattern { text: text.into(), whole_word, ignore_case }
    }

    #[test]
    fn whole_words_only_for_star() {
        let text = "foo foobar _foo foo.x Foo\nfoo";
        assert_eq!(find_all(text, &pattern("foo", true, false)), vec![0..3, 16..19, 26..29]);
        assert_eq!(find_all(text, &pattern("foo", false, false)), vec![0..3, 4..7, 12..15, 16..19, 26..29]);
        assert_eq!(find_all(text, &pattern("foo", false, true)).len(), 6);
        assert!(find_all(text, &pattern("", false, false)).is_empty());
        // Next to multibyte characters.
        assert_eq!(find_all("é x é", &pattern("x", true, false)), vec![3..4]);
        assert!(find_all("éxé", &pattern("x", true, false)).is_empty());
    }

    #[test]
    fn n_and_shift_n_wrap_around() {
        let m = [2..5, 10..13, 20..23];
        assert_eq!(step_match(&m, 2, true), Some(1));
        assert_eq!(step_match(&m, 0, true), Some(0));
        assert_eq!(step_match(&m, 11, true), Some(2));
        assert_eq!(step_match(&m, 20, true), Some(0));
        assert_eq!(step_match(&m, 10, false), Some(0));
        assert_eq!(step_match(&m, 11, false), Some(1));
        assert_eq!(step_match(&m, 2, false), Some(2));
        assert_eq!(step_match(&[], 2, false), None);
        // A single match is found again from itself.
        let one = std::slice::from_ref(&(4..6));
        assert_eq!(step_match(one, 4, true), Some(0));
        assert_eq!(step_match(one, 4, false), Some(0));
    }
}
