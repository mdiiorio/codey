//! The OSC 7501 Program Status Protocol: a program in the terminal (Claude
//! Code, Codex and other agents, build tools) reports whether it is working,
//! waiting on the user, done or failed. Spec:
//! <https://control-codes.page/proposals/osc-7501/>.
//!
//! `alacritty_terminal` drops OSC codes it doesn't know, so the terminal tab
//! runs the shell's output through a [`Scanner`] as it is read, before the
//! parser sees it. The scanner looks only for ESC, so plain output costs one
//! pass over the bytes. [`Records`] keeps what the programs reported.

use std::collections::BTreeMap;

/// The answer to a program's `OSC 7501 ; ?`: this terminal supports the
/// protocol, with the base states and kinds.
pub const QUERY_REPLY: &[u8] = b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

/// Longest sequence the spec allows; a longer one is dropped.
const MAX_SEQUENCE: usize = 4096;
/// Records kept at once; reports for more are dropped.
const MAX_RECORDS: usize = 256;
const MAX_MSG: usize = 2048;
const MAX_TITLE: usize = 192;

/// What the scanner found in the output that the terminal acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    /// `OSC 7501 ; ?`: answer with [`QUERY_REPLY`].
    Query,
    Report(Report),
    /// A new shell prompt (OSC 133 ; A).
    Prompt,
    /// A full reset (RIS, `ESC c`).
    Reset,
    /// The body of an OSC 7501 as the program wrote it (after `7501;`),
    /// before parsing, sent only by a scanner with `raw` set: for the log.
    Raw(String),
}

/// One status report: replaces the record at `id` (`None` is the root).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub id: Option<String>,
    pub state: Option<State>,
    pub kind: Option<Kind>,
    pub progress: Option<u8>,
    pub app: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

/// A record's state. `None` in a report means `clear`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    // In rising order of how much it needs the user, for `Records::summary`.
    Idle,
    Done,
    Working,
    Error,
    Blocked,
}

/// Why a blocked program waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Permission,
    Question,
    Auth,
}

#[derive(Debug, Default)]
enum Mode {
    #[default]
    Ground,
    /// After ESC.
    Esc,
    /// Inside an OSC body, which `buf` collects.
    Osc,
    /// ESC inside an OSC body: `\` ends it.
    OscEsc,
    /// Inside an OSC that isn't ours, or is too long: skipped to its end.
    Skip,
    SkipEsc,
}

/// Finds OSC 7501 sequences (and the prompt and reset marks that clear
/// records) in a byte stream that may split them across reads.
#[derive(Debug, Default)]
pub struct Scanner {
    mode: Mode,
    buf: Vec<u8>,
    /// Also send each OSC 7501 as written ([`Signal::Raw`]), valid or not.
    pub raw: bool,
}

impl Scanner {
    pub fn feed(&mut self, mut bytes: &[u8], mut on: impl FnMut(Signal)) {
        while !bytes.is_empty() {
            if let Mode::Ground = self.mode {
                // The fast path: plain output up to the next ESC.
                match bytes.iter().position(|&b| b == 0x1b) {
                    Some(at) => bytes = &bytes[at + 1..],
                    None => return,
                }
                self.mode = Mode::Esc;
                continue;
            }
            let b = bytes[0];
            bytes = &bytes[1..];
            self.mode = match std::mem::take(&mut self.mode) {
                Mode::Ground => unreachable!(),
                Mode::Esc => match b {
                    b']' => {
                        self.buf.clear();
                        Mode::Osc
                    }
                    b'c' => {
                        on(Signal::Reset);
                        Mode::Ground
                    }
                    0x1b => Mode::Esc,
                    _ => Mode::Ground,
                },
                Mode::Osc => match b {
                    0x07 => {
                        self.finish(&mut on);
                        Mode::Ground
                    }
                    0x1b => Mode::OscEsc,
                    // Control characters other than the terminators cancel an OSC.
                    0x18 | 0x1a => Mode::Ground,
                    _ => {
                        self.buf.push(b);
                        if self.wanted() { Mode::Osc } else { Mode::Skip }
                    }
                },
                Mode::OscEsc => match b {
                    b'\\' => {
                        self.finish(&mut on);
                        Mode::Ground
                    }
                    // Another sequence starts: this one was cut short.
                    b']' => {
                        self.buf.clear();
                        Mode::Osc
                    }
                    _ => Mode::Ground,
                },
                Mode::Skip => match b {
                    0x07 | 0x18 | 0x1a => Mode::Ground,
                    0x1b => Mode::SkipEsc,
                    _ => Mode::Skip,
                },
                Mode::SkipEsc => match b {
                    b'\\' => Mode::Ground,
                    b']' => {
                        self.buf.clear();
                        Mode::Osc
                    }
                    _ => Mode::Ground,
                },
            };
        }
    }

    /// The body so far could still be OSC 7501 or 133, and isn't too long.
    fn wanted(&self) -> bool {
        let b = &self.buf[..];
        let prefix = |p: &[u8]| if b.len() <= p.len() { p.starts_with(b) } else { b.starts_with(p) };
        (prefix(b"7501;") && b.len() <= MAX_SEQUENCE) || (prefix(b"133;") && b.len() <= 64)
    }

    fn finish(&mut self, on: &mut impl FnMut(Signal)) {
        let body = std::mem::take(&mut self.buf);
        if let Some(rest) = body.strip_prefix(b"7501;") {
            if self.raw {
                on(Signal::Raw(String::from_utf8_lossy(rest).into_owned()));
            }
            if let Some(signal) = parse(rest) {
                on(signal);
            }
        } else if body.starts_with(b"133;A") {
            on(Signal::Prompt);
        }
        self.buf = body;
        self.buf.clear();
    }
}

/// Parses the body of an OSC 7501 after `7501;`.
pub fn parse(body: &[u8]) -> Option<Signal> {
    let body = std::str::from_utf8(body).ok()?;
    let mut pairs = body.split(':');
    if body.starts_with('?') {
        // A query; a terminal's answer (`?:states=…`) looks the same, but
        // programs don't send those to the terminal.
        return Some(Signal::Query);
    }
    let mut report = Report { id: None, state: None, kind: None, progress: None, app: None, title: None, msg: None };
    let mut state = None;
    for pair in pairs.by_ref() {
        let Some((key, value)) = pair.split_once('=') else { continue };
        if key.is_empty() || key.len() > 16 || !key.bytes().all(|b| b.is_ascii_lowercase()) || !value.bytes().all(value_byte) {
            continue;
        }
        match key {
            "state" => state = Some(value),
            "id" => report.id = valid_id(value).then(|| value.to_string()),
            "kind" => {
                report.kind = match value {
                    "permission" => Some(Kind::Permission),
                    "question" => Some(Kind::Question),
                    "auth" => Some(Kind::Auth),
                    _ => None,
                }
            }
            "progress" => report.progress = value.parse().ok().filter(|p| *p <= 100),
            "app" => report.app = (value.len() <= 32).then(|| value.to_string()),
            "title" => report.title = decode_text(value, MAX_TITLE),
            "msg" => report.msg = decode_text(value, MAX_MSG),
            _ => {}
        }
    }
    report.state = match state? {
        "clear" => None,
        "idle" => Some(State::Idle),
        "working" => Some(State::Working),
        "blocked" => Some(State::Blocked),
        "done" => Some(State::Done),
        "error" => Some(State::Error),
        _ => return None,
    };
    if report.state != Some(State::Blocked) {
        report.kind = None;
    }
    Some(Signal::Report(report))
}

fn value_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b)
}

fn valid_id(id: &str) -> bool {
    id.len() <= 128 && id.split('/').count() <= 8 && id.split('/').all(|s| !s.is_empty() && s.len() <= 32)
}

/// Base64 (padding optional) of UTF-8, on one line, at most `max` bytes decoded.
fn decode_text(value: &str, max: usize) -> Option<String> {
    let bytes = decode_base64(value)?;
    if bytes.len() > max {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    Some(text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect())
}

fn decode_base64(value: &str) -> Option<Vec<u8>> {
    let digits = value.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(digits.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for &c in digits {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// One program's (or one part of a program's) last report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub state: State,
    pub kind: Option<Kind>,
    pub progress: Option<u8>,
    pub app: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

/// The records the programs in one terminal reported, by id (`""` is the root).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Records(BTreeMap<String, Record>);

impl Records {
    /// Applies `signal`; returns whether anything changed.
    pub fn apply(&mut self, signal: Signal) -> bool {
        match signal {
            Signal::Query | Signal::Raw(_) => false,
            Signal::Report(report) => self.report(report),
            // The program that reported working or blocked has ended.
            Signal::Prompt => self.drop_where(|r| matches!(r.state, State::Working | State::Blocked | State::Idle)),
            Signal::Reset => self.drop_where(|_| true),
        }
    }

    fn report(&mut self, report: Report) -> bool {
        let id = report.id.unwrap_or_default();
        let Some(state) = report.state else {
            // Clear the record and everything beneath it; no id clears all.
            if id.is_empty() {
                return self.drop_where(|_| true);
            }
            let before = self.0.len();
            let child = format!("{id}/");
            self.0.retain(|k, _| *k != id && !k.starts_with(&child));
            return self.0.len() != before;
        };
        if !self.0.contains_key(&id) && self.0.len() >= MAX_RECORDS {
            return false;
        }
        let record = Record { state, kind: report.kind, progress: report.progress, app: report.app, title: report.title, msg: report.msg };
        self.0.insert(id, record.clone()) != Some(record)
    }

    /// The program ended (the shell exited): only results are left.
    pub fn program_ended(&mut self) -> bool {
        self.drop_where(|r| matches!(r.state, State::Working | State::Blocked | State::Idle))
    }

    /// The user came back to the terminal: done and error have been seen.
    pub fn seen(&mut self) -> bool {
        self.drop_where(|r| matches!(r.state, State::Done | State::Error))
    }

    fn drop_where(&mut self, f: impl Fn(&Record) -> bool) -> bool {
        let before = self.0.len();
        self.0.retain(|_, r| !f(r));
        self.0.len() != before
    }

    /// The record that most needs the user: blocked, then error, working,
    /// done, idle; the root first among equals.
    pub fn summary(&self) -> Option<&Record> {
        self.0.values().rev().max_by_key(|r| r.state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_bodies_for_the_log() {
        let mut scanner = Scanner { raw: true, ..Default::default() };
        let mut seen = Vec::new();
        scanner.feed(b"x\x1b]7501;state=working:title=YQ\x1b\\\x1b]7501;nonsense\x07\x1b]0;t\x07", |s| seen.push(s));
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert_eq!(seen[0], Signal::Raw("state=working:title=YQ".into()));
        assert!(matches!(seen[1], Signal::Report(_)));
        assert_eq!(seen[2], Signal::Raw("nonsense".into()), "an invalid report is logged too");
        // Off by default.
        let mut seen = Vec::new();
        Scanner::default().feed(b"\x1b]7501;nonsense\x07", |s| seen.push(s));
        assert!(seen.is_empty());
    }

    fn scan(chunks: &[&[u8]]) -> Vec<Signal> {
        let mut scanner = Scanner::default();
        let mut out = Vec::new();
        for chunk in chunks {
            scanner.feed(chunk, |s| out.push(s));
        }
        out
    }

    fn report(state: Option<State>) -> Report {
        Report { id: None, state, kind: None, progress: None, app: None, title: None, msg: None }
    }

    #[test]
    fn finds_reports_with_either_terminator() {
        let out = scan(&[b"hello \x1b]7501;state=working\x07 there \x1b]7501;state=done\x1b\\!"]);
        assert_eq!(out, [Signal::Report(report(Some(State::Working))), Signal::Report(report(Some(State::Done)))]);
    }

    #[test]
    fn finds_a_sequence_split_across_reads() {
        let input = b"ab\x1b]7501;state=blocked:kind=permission:msg=UnVuIGxzPw\x1b\\cd";
        for at in 0..input.len() {
            let out = scan(&[&input[..at], &input[at..]]);
            let mut want = report(Some(State::Blocked));
            want.kind = Some(Kind::Permission);
            want.msg = Some("Run ls?".into());
            assert_eq!(out, [Signal::Report(want)], "split at {at}");
        }
    }

    #[test]
    fn finds_the_query_prompt_and_reset() {
        assert_eq!(scan(&[b"\x1b]7501;?\x1b\\\x1b[c"]), [Signal::Query]);
        assert_eq!(scan(&[b"\x1b]133;A\x07$ "]), [Signal::Prompt]);
        assert_eq!(scan(&[b"\x1bc"]), [Signal::Reset]);
    }

    #[test]
    fn skips_other_sequences() {
        assert_eq!(scan(&[b"\x1b]0;title\x07\x1b[31mred\x1b]75012;state=done\x07\x1b]133;B\x07"]), []);
        // A title that contains the prefix isn't a report.
        assert_eq!(scan(&[b"\x1b]2;7501;state=done\x07"]), []);
    }

    #[test]
    fn drops_a_sequence_that_is_too_long() {
        let mut long = b"\x1b]7501;state=working:msg=".to_vec();
        long.extend(std::iter::repeat_n(b'A', MAX_SEQUENCE));
        long.extend(b"\x07\x1b]7501;state=done\x07");
        assert_eq!(scan(&[&long]), [Signal::Report(report(Some(State::Done)))]);
    }

    #[test]
    fn parses_fields_and_ignores_bad_ones() {
        let Some(Signal::Report(r)) = parse(b"state=working:progress=40:app=claude:id=a/b:title=Q2xhdWRl:bogus=1:x") else { panic!() };
        assert_eq!(
            (r.state, r.progress, r.app.as_deref(), r.id.as_deref(), r.title.as_deref()),
            (Some(State::Working), Some(40), Some("claude"), Some("a/b"), Some("Claude"))
        );
        assert_eq!(parse(b"progress=10"), None);
        assert_eq!(parse(b"state=sleeping"), None);
        let Some(Signal::Report(r)) = parse(b"state=done:progress=101:kind=question:id=a//b") else { panic!() };
        assert_eq!((r.progress, r.kind, r.id), (None, None, None));
        assert_eq!(parse(b"state=clear"), Some(Signal::Report(report(None))));
    }

    #[test]
    fn records_keep_the_most_urgent_on_top() {
        let mut records = Records::default();
        assert!(records.summary().is_none());
        let at = |id: &str, state| {
            let mut r = report(Some(state));
            r.id = Some(id.into());
            Signal::Report(r)
        };
        assert!(records.apply(Signal::Report(report(Some(State::Working)))));
        assert!(!records.apply(Signal::Report(report(Some(State::Working)))));
        records.apply(at("sub", State::Blocked));
        assert_eq!(records.summary().map(|r| r.state), Some(State::Blocked));
        records.apply(at("sub/x", State::Done));
        // Clearing a record clears its children.
        let mut clear = report(None);
        clear.id = Some("sub".into());
        assert!(records.apply(Signal::Report(clear)));
        assert_eq!(records.summary().map(|r| r.state), Some(State::Working));
        records.apply(Signal::Report(report(Some(State::Done))));
        records.apply(at("other", State::Working));
        assert!(records.apply(Signal::Prompt));
        assert_eq!(records.summary().map(|r| r.state), Some(State::Done));
        assert!(records.seen());
        assert!(records.summary().is_none());
    }

    #[test]
    fn decodes_base64_with_or_without_padding() {
        assert_eq!(decode_base64("aGk=").as_deref(), Some(&b"hi"[..]));
        assert_eq!(decode_base64("aGk").as_deref(), Some(&b"hi"[..]));
        assert_eq!(decode_text("bGluZQpicmVhaw", 100).as_deref(), Some("line break"));
        assert_eq!(decode_base64("a*"), None);
    }
}
