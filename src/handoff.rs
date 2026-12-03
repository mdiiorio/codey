//! Handing a request from the command line to the running app.
//!
//! Inside `Codey.app`, `codey PATH` validates its arguments, then asks macOS
//! to open a `codey://open?...` URL with the app it lives in. macOS starts
//! the app if it isn't running, or gives the URL to the running one, which
//! opens a window (or brings the folder's window to the front). Finder hands
//! the app `file://` URLs the same way (a folder dropped on the Dock icon).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// A window to open: the directory to list, and a file in it to show.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// Canonical.
    pub dir: PathBuf,
    /// Relative to `dir`, with `/` separators.
    pub file: Option<String>,
    /// 1-based line of `file` to scroll to.
    pub line: Option<u32>,
    /// Show `file` in the diff pane.
    pub diff: bool,
    /// A `--lang` value, as typed (`rust`, `plain`).
    pub lang: Option<String>,
}

/// What a URL given to the app asks for.
#[derive(Debug, PartialEq)]
pub enum Incoming {
    /// `codey://open?...`, from the command line.
    Request(Request),
    /// `file://...`, from Finder or the Dock: open it as `codey PATH` would.
    Path(PathBuf),
}

const SCHEME: &str = "codey://open?";

pub fn to_url(req: &Request) -> String {
    let mut url = String::from(SCHEME);
    url.push_str("dir=");
    url.push_str(&encode(&os_bytes(req.dir.as_os_str())));
    if let Some(file) = &req.file {
        url.push_str("&file=");
        url.push_str(&encode(file.as_bytes()));
    }
    if let Some(line) = req.line {
        url.push_str(&format!("&line={line}"));
    }
    if req.diff {
        url.push_str("&diff=1");
    }
    if let Some(lang) = &req.lang {
        url.push_str("&lang=");
        url.push_str(&encode(lang.as_bytes()));
    }
    url
}

/// Read a URL the app was given; `None` for one it doesn't know.
pub fn parse_url(url: &str) -> Option<Incoming> {
    if let Some(path) = url.strip_prefix("file://") {
        // `file:///Users/...`, or with a host: `file://localhost/Users/...`.
        let path = &path[path.find('/')?..];
        let path = path.split(['?', '#']).next()?;
        return Some(Incoming::Path(path_from_bytes(decode(path)?)));
    }
    let query = url.strip_prefix(SCHEME)?;
    let mut req = Request { dir: PathBuf::new(), file: None, line: None, diff: false, lang: None };
    let mut has_dir = false;
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = decode(value)?;
        match key {
            "dir" => {
                req.dir = path_from_bytes(value);
                has_dir = true;
            }
            "file" => req.file = Some(String::from_utf8(value).ok()?),
            "line" => req.line = Some(std::str::from_utf8(&value).ok()?.parse().ok().filter(|&n| n > 0)?),
            "diff" => req.diff = value == b"1",
            "lang" => req.lang = Some(String::from_utf8(value).ok()?),
            _ => {}
        }
    }
    (has_dir && req.dir.is_absolute()).then_some(Incoming::Request(req))
}

/// The `.app` bundle this binary runs from, if any: `Codey.app` for
/// `Codey.app/Contents/MacOS/codey` (following symlinks, so a `codey` on the
/// PATH that links into the bundle counts). A binary built by cargo isn't
/// in one, so it runs its own windows.
pub fn bundle() -> Option<PathBuf> {
    let exe = std::fs::canonicalize(std::env::current_exe().ok()?).ok()?;
    bundle_of(&exe)
}

fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let is_app = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && app.extension().is_some_and(|e| e == "app")
        && contents.join("Info.plist").is_file();
    is_app.then(|| app.to_path_buf())
}

/// Give `url` to the app at `app`, starting it if needed. Returns once macOS
/// has passed it on; the window opens in the app.
pub fn send(app: &Path, url: &str) -> Result<(), String> {
    let status = std::process::Command::new("/usr/bin/open")
        .arg("-a")
        .arg(app)
        .arg(url)
        .status()
        .map_err(|e| format!("can't run open: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("open failed for {}", app.display()))
    }
}

fn os_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        s.as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        s.to_string_lossy().into_owned().into_bytes()
    }
}

fn path_from_bytes(bytes: Vec<u8>) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        PathBuf::from(OsString::from_vec(bytes))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(OsString::from(String::from_utf8_lossy(&bytes).into_owned()))
    }
}

/// Percent-encode everything but unreserved characters and `/`.
fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> Request {
        Request {
            dir: PathBuf::from("/Users/me/src/my repo & co"),
            file: Some("src/a b%c.rs".into()),
            line: Some(60),
            diff: true,
            lang: Some("rust".into()),
        }
    }

    #[test]
    fn request_round_trips() {
        let url = to_url(&req());
        assert!(url.starts_with("codey://open?dir=/Users/me/src/my%20repo%20%26%20co&file=src/a%20b%25c.rs"));
        assert_eq!(parse_url(&url), Some(Incoming::Request(req())));
        let bare = Request { dir: "/x".into(), file: None, line: None, diff: false, lang: None };
        assert_eq!(to_url(&bare), "codey://open?dir=/x");
        assert_eq!(parse_url(&to_url(&bare)), Some(Incoming::Request(bare)));
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_dir_round_trips() {
        let dir = path_from_bytes(b"/tmp/\xff\xfe".to_vec());
        let r = Request { dir, file: None, line: None, diff: false, lang: None };
        assert_eq!(parse_url(&to_url(&r)), Some(Incoming::Request(r)));
    }

    #[test]
    fn file_urls() {
        assert_eq!(parse_url("file:///Users/me/my%20dir/"), Some(Incoming::Path("/Users/me/my dir/".into())));
        assert_eq!(parse_url("file://localhost/tmp/x.rs"), Some(Incoming::Path("/tmp/x.rs".into())));
    }

    #[test]
    fn bad_urls() {
        assert_eq!(parse_url("https://example.com"), None);
        assert_eq!(parse_url("codey://open?file=a.rs"), None);
        assert_eq!(parse_url("codey://open?dir=relative"), None);
        assert_eq!(parse_url("codey://open?dir=/x&line=0"), None);
        assert_eq!(parse_url("codey://open?dir=/x%zz"), None);
    }

    #[test]
    fn bundle_layout() {
        let tmp = std::env::temp_dir().join(format!("codey-test-bundle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let macos = tmp.join("Codey.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        assert_eq!(bundle_of(&macos.join("codey")), None, "no Info.plist");
        std::fs::write(tmp.join("Codey.app/Contents/Info.plist"), "").unwrap();
        assert_eq!(bundle_of(&macos.join("codey")), Some(tmp.join("Codey.app")));
        assert_eq!(bundle_of(Path::new("/x/target/debug/codey")), None);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
