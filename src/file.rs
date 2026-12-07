//! File loading and validation. No GPUI dependency.

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Files larger than this are rejected.
pub const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// How much of the start of the content is scanned for NUL bytes.
const BINARY_SCAN: usize = 8 * 1024;
const BOM: &[u8] = b"\xEF\xBB\xBF";

/// A file ready to display.
#[derive(Debug)]
pub struct LoadedFile {
    /// Name used in messages and the title: the path as typed.
    pub name: String,
    /// Canonical path.
    pub path: PathBuf,
    /// Decoded text: BOM stripped, LF line endings.
    pub text: String,
    /// True if the bytes were not valid UTF-8 and were decoded lossily.
    pub lossy: bool,
}

impl LoadedFile {
    pub fn line_count(&self) -> usize {
        if self.text.is_empty() {
            1
        } else {
            self.text.lines().count() + usize::from(self.text.ends_with('\n'))
        }
    }

    pub fn first_line(&self) -> &str {
        self.text.lines().next().unwrap_or("")
    }
}

#[derive(Debug)]
pub enum LoadError {
    /// Not found, a directory, permission denied, or otherwise unreadable.
    File(io::Error),
    IsDirectory,
    TooLarge,
    Binary,
}

impl LoadError {
    pub fn exit_code(&self) -> i32 {
        match self {
            LoadError::File(_) | LoadError::IsDirectory => 1,
            LoadError::TooLarge | LoadError::Binary => 3,
        }
    }
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::File(e) => f.write_str(&describe_io(e)),
            LoadError::IsDirectory => f.write_str("Is a directory"),
            LoadError::TooLarge => write!(f, "file too large (limit is {} MB)", MAX_BYTES / (1024 * 1024)),
            LoadError::Binary => f.write_str("binary file not shown"),
        }
    }
}

impl std::error::Error for LoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            LoadError::File(e) => Some(e),
            _ => None,
        }
    }
}

impl LoadError {
    /// The file isn't there (as opposed to there but unreadable), also when
    /// a directory above it has become a file.
    pub fn is_not_found(&self) -> bool {
        matches!(self, LoadError::File(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory))
    }
}

/// Like `io::Error`'s Display, but without the "(os error N)" suffix.
fn describe_io(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::NotFound => "No such file or directory".into(),
        io::ErrorKind::PermissionDenied => "Permission denied".into(),
        io::ErrorKind::IsADirectory => "Is a directory".into(),
        _ => {
            let s = e.to_string();
            match s.find(" (os error") {
                Some(i) => s[..i].to_string(),
                None => s,
            }
        }
    }
}

/// Load and validate a file from disk. `name` is the path as the user typed it.
pub fn load_path(path: &Path, name: &str) -> Result<LoadedFile, LoadError> {
    let meta = std::fs::metadata(path).map_err(LoadError::File)?;
    if meta.is_dir() {
        return Err(LoadError::IsDirectory);
    }
    let mut file = File::open(path).map_err(LoadError::File)?;
    if meta.len() > MAX_BYTES {
        return Err(LoadError::TooLarge);
    }
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let bytes = read_limited(&mut file)?;
    let (text, lossy) = decode(bytes)?;
    Ok(LoadedFile { name: name.to_string(), path: canonical, text, lossy })
}

/// Read everything, failing once past `MAX_BYTES`.
fn read_limited(reader: impl Read) -> Result<Vec<u8>, LoadError> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(LoadError::File)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(LoadError::TooLarge);
    }
    Ok(bytes)
}

/// Binary check, BOM strip, UTF-8 decode (lossy fallback), CRLF → LF.
pub fn decode(mut bytes: Vec<u8>) -> Result<(String, bool), LoadError> {
    let scan = &bytes[..bytes.len().min(BINARY_SCAN)];
    if scan.contains(&0) {
        return Err(LoadError::Binary);
    }
    if bytes.starts_with(BOM) {
        bytes.drain(..BOM.len());
    }
    let (text, lossy) = match String::from_utf8(bytes) {
        Ok(s) => (s, false),
        Err(e) => (String::from_utf8_lossy(e.as_bytes()).into_owned(), true),
    };
    let text = if text.contains("\r\n") { text.replace("\r\n", "\n") } else { text };
    Ok((text, lossy))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("codey-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let p = self.0.join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn gone_is_told_from_unreadable() {
        let dir = TempDir::new("gone");
        let blocker = dir.file("blocker", b"x");
        let gone = |path: &Path| load_path(path, "x").unwrap_err().is_not_found();
        assert!(gone(&dir.0.join("missing.rs")));
        assert!(gone(&blocker.join("below.rs")), "a directory above became a file");
        assert!(!gone(&dir.0), "a directory");
        assert!(!gone(&dir.file("b.bin", b"\0\x01")), "binary");
    }

    #[test]
    fn missing_file() {
        let err = load_path(Path::new("/definitely/not/here.rs"), "here.rs").unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert_eq!(err.to_string(), "No such file or directory");
    }

    #[test]
    fn directory() {
        let dir = TempDir::new("dir");
        let err = load_path(&dir.0, ".").unwrap_err();
        assert!(matches!(err, LoadError::IsDirectory));
        assert_eq!(err.exit_code(), 1);
    }

    #[test]
    fn empty_file_is_allowed() {
        let dir = TempDir::new("empty");
        let p = dir.file("empty.rs", b"");
        let f = load_path(&p, "empty.rs").unwrap();
        assert_eq!(f.text, "");
        assert!(!f.lossy);
        assert_eq!(f.line_count(), 1);
        assert!(f.path.is_absolute());
    }

    #[test]
    fn nul_in_first_8k_is_binary() {
        let err = decode(b"PNG\0\x01\x02".to_vec()).unwrap_err();
        assert!(matches!(err, LoadError::Binary));
        assert_eq!(err.exit_code(), 3);
        assert_eq!(err.to_string(), "binary file not shown");
    }

    #[test]
    fn nul_after_8k_is_not_checked() {
        let mut bytes = vec![b'a'; BINARY_SCAN];
        bytes.push(0);
        assert!(decode(bytes).is_ok());
    }

    #[test]
    fn size_limit() {
        let dir = TempDir::new("big");
        let p = dir.0.join("big.txt");
        let f = File::create(&p).unwrap();
        f.set_len(MAX_BYTES + 1).unwrap(); // sparse; never read
        let err = load_path(&p, "big.txt").unwrap_err();
        assert!(matches!(err, LoadError::TooLarge));
        assert_eq!(err.exit_code(), 3);
    }

    #[test]
    fn invalid_utf8_is_lossy() {
        let (text, lossy) = decode(b"ok \xFF\xFE bad".to_vec()).unwrap();
        assert!(lossy);
        assert!(text.contains('\u{FFFD}'));
    }

    #[test]
    fn crlf_normalized() {
        let (text, _) = decode(b"a\r\nb\r\n".to_vec()).unwrap();
        assert_eq!(text, "a\nb\n");
    }

    #[test]
    fn bom_stripped() {
        let (text, lossy) = decode(b"\xEF\xBB\xBFhello".to_vec()).unwrap();
        assert_eq!(text, "hello");
        assert!(!lossy);
    }

    #[test]
    fn first_line_and_line_count() {
        let dir = TempDir::new("lines");
        let p = dir.file("run.sh", b"#!/bin/sh\necho hi\n");
        let f = load_path(&p, "run.sh").unwrap();
        assert_eq!(f.name, "run.sh");
        assert_eq!(f.first_line(), "#!/bin/sh");
        assert_eq!(f.line_count(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn permission_denied() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("perm");
        let p = dir.file("secret.rs", b"x");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = load_path(&p, "secret.rs");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        // Root can read anything; only assert when the open actually failed.
        if let Err(err) = result {
            assert_eq!(err.exit_code(), 1);
            assert_eq!(err.to_string(), "Permission denied");
        }
    }
}
