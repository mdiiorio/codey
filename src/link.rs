//! Where a terminal link (OSC 8) goes: a file, perhaps at a line, or a web
//! address. No GPUI here, so it can be tested on its own.

use std::path::PathBuf;

#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    /// A `file:` link: an absolute path, and the line (1-based) and column
    /// written after it as `:line[:column]` or `#L<line>`, if any.
    File { path: PathBuf, line: Option<u32>, column: Option<u32> },
    /// An `http:`, `https:` or `mailto:` link, handed to the system as it is.
    Web(String),
}

/// Reads a link's URI. Other schemes give `Err` with the scheme, so the caller can say why nothing opened:
/// a link is followed only when the user ⌘-clicks it, but a program chose
/// where it goes, so it can't start arbitrary handlers.
pub fn parse(uri: &str) -> Result<Target, String> {
    let scheme = uri.split_once(':').map(|(s, _)| s.to_ascii_lowercase()).unwrap_or_default();
    match scheme.as_str() {
        "http" | "https" | "mailto" => Ok(Target::Web(uri.to_string())),
        "file" => file(&uri[5..]).ok_or(scheme),
        _ => Err(scheme),
    }
}

/// The part of a `file:` URI after the scheme.
fn file(rest: &str) -> Option<Target> {
    // `file:///path`, `file://host/path` or `file:/path`. The host is
    // ignored: programs write this machine's name there, and a path that
    // isn't here simply won't open.
    let path = match rest.strip_prefix("//") {
        Some(rest) => &rest[rest.find('/')?..],
        None => rest,
    };
    if !path.starts_with('/') {
        return None;
    }
    let (path, fragment) = match path.split_once('#') {
        Some((path, fragment)) => (path, Some(fragment)),
        None => (path, None),
    };
    let path = path.split_once('?').map_or(path, |(p, _)| p);
    let mut path = decode(path)?;
    let (mut line, mut column) = (None, None);
    if let Some(n) = fragment.and_then(|f| f.strip_prefix('L').or(Some(f))).and_then(|f| f.parse().ok()) {
        line = Some(n);
    } else {
        // `path:12` or `path:12:5`. A file named `x:12` can't be opened this
        // way, which every terminal that reads these accepts.
        let (rest, last) = split_number(&path);
        if let Some(last) = last {
            match split_number(rest) {
                (rest2, Some(first)) => (path, line, column) = (rest2.to_string(), Some(first), Some(last)),
                _ => (path, line) = (rest.to_string(), Some(last)),
            }
        }
    }
    Some(Target::File { path: PathBuf::from(path), line: line.filter(|&n| n > 0), column: column.filter(|&n| n > 0) })
}

/// `("a/b.rs", Some(12))` for `"a/b.rs:12"`, else the text and `None`.
fn split_number(s: &str) -> (&str, Option<u32>) {
    match s.rsplit_once(':') {
        Some((rest, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => match n.parse() {
            Ok(n) => (rest, Some(n)),
            Err(_) => (s, None),
        },
        _ => (s, None),
    }
}

/// A `file://` URL for an absolute path, escaped, to hand to the system.
pub fn file_url(path: &std::path::Path) -> String {
    let mut url = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            url.push(b as char);
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

/// `%xx` escapes undone; `None` if they don't make UTF-8.
fn decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(b) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, line: Option<u32>, column: Option<u32>) -> Result<Target, String> {
        Ok(Target::File { path: PathBuf::from(path), line, column })
    }

    #[test]
    fn web_links_pass_through() {
        assert_eq!(parse("https://example.com/a?b#c"), Ok(Target::Web("https://example.com/a?b#c".into())));
        assert_eq!(parse("HTTP://x"), Ok(Target::Web("HTTP://x".into())));
        assert_eq!(parse("mailto:a@b.c"), Ok(Target::Web("mailto:a@b.c".into())));
    }

    #[test]
    fn other_schemes_are_refused() {
        assert_eq!(parse("javascript:alert(1)"), Err("javascript".into()));
        assert_eq!(parse("vscode://file/a"), Err("vscode".into()));
        assert_eq!(parse("no scheme"), Err(String::new()));
    }

    #[test]
    fn file_links() {
        assert_eq!(parse("file:///Users/me/src/main.rs"), file("/Users/me/src/main.rs", None, None));
        assert_eq!(parse("file://localhost/a/b.rs"), file("/a/b.rs", None, None));
        assert_eq!(parse("file:/a/b.rs"), file("/a/b.rs", None, None));
        assert_eq!(parse("file:///a/my%20file.rs"), file("/a/my file.rs", None, None));
        assert_eq!(parse("file:///a/%E2%9C%93.rs"), file("/a/✓.rs", None, None));
    }

    #[test]
    fn file_links_with_a_place() {
        assert_eq!(parse("file:///a/b.rs:12"), file("/a/b.rs", Some(12), None));
        assert_eq!(parse("file:///a/b.rs:12:5"), file("/a/b.rs", Some(12), Some(5)));
        assert_eq!(parse("file:///a/b.rs#L40"), file("/a/b.rs", Some(40), None));
        assert_eq!(parse("file:///a/b.rs#40"), file("/a/b.rs", Some(40), None));
        assert_eq!(parse("file:///a/b.rs:0"), file("/a/b.rs", None, None));
        assert_eq!(parse("file:///a/b.rs:x"), file("/a/b.rs:x", None, None));
    }

    #[test]
    fn file_urls_are_escaped() {
        assert_eq!(file_url(std::path::Path::new("/a/my file#1.rs")), "file:///a/my%20file%231.rs");
        let back = parse(&file_url(std::path::Path::new("/a/✓ b.rs")));
        assert_eq!(back, file("/a/✓ b.rs", None, None));
    }

    #[test]
    fn odd_file_links() {
        assert_eq!(parse("file://my-mac.local/a/b.rs"), file("/a/b.rs", None, None));
        assert_eq!(parse("file://a"), Err("file".into()));
        assert_eq!(parse("file:relative/path"), Err("file".into()));
    }
}
