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
}
