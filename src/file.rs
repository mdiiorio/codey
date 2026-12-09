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
/// Images wider or taller than this, in pixels, aren't shown: the GPU's
/// largest texture.
pub const MAX_IMAGE_SIDE: u32 = 16384;
/// How much of the start of a file is read to tell whether it is an image.
const IMAGE_SNIFF: u64 = 64;

/// A file ready to display.
#[derive(Debug)]
pub struct LoadedFile {
    /// Canonical path.
    pub path: PathBuf,
    /// Decoded text: BOM stripped, LF line endings.
    pub text: String,
    /// True if the bytes were not valid UTF-8 and were decoded lossily.
    pub lossy: bool,
    /// The file is an image, shown as a picture: `text` is empty. Only its
    /// header has been read; the viewer decodes it.
    pub image: Option<ImageFile>,
}

/// An image file, as its header describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageFile {
    /// Canonical path.
    pub path: PathBuf,
    /// `PNG`, `JPEG`, ...
    pub format: &'static str,
    pub width: u32,
    pub height: u32,
    /// Size on disk.
    pub bytes: u64,
}

impl ImageFile {
    /// `PNG · 1920×1080 · 340 KB`.
    pub fn status(&self) -> String {
        format!("{} · {}×{} · {}", self.format, self.width, self.height, human_size(self.bytes))
    }
}

/// `512 bytes`, `340 KB`, `2.4 MB` (powers of 1024).
fn human_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * KB;
    if bytes < KB {
        format!("{bytes} {}", if bytes == 1 { "byte" } else { "bytes" })
    } else if bytes < MB {
        format!("{} KB", (bytes + KB / 2) / KB)
    } else {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    }
}

/// The formats shown as pictures: ones whose first bytes say what they are
/// (so a text file is never taken for one) and that the viewer can decode.
fn image_format_name(format: image::ImageFormat) -> Option<&'static str> {
    use image::ImageFormat as F;
    Some(match format {
        F::Png => "PNG",
        F::Jpeg => "JPEG",
        F::Gif => "GIF",
        F::WebP => "WebP",
        F::Bmp => "BMP",
        F::Tiff => "TIFF",
        F::Ico => "ICO",
        _ => return None,
    })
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
    /// An image too wide or tall to draw.
    ImageTooLarge,
}

impl LoadError {
    pub fn exit_code(&self) -> i32 {
        match self {
            LoadError::File(_) | LoadError::IsDirectory => 1,
            LoadError::TooLarge | LoadError::Binary | LoadError::ImageTooLarge => 3,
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
            LoadError::ImageTooLarge => write!(f, "image too large to show (limit is {MAX_IMAGE_SIDE} pixels a side)"),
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

/// Load and validate a file from disk.
pub fn load_path(path: &Path) -> Result<LoadedFile, LoadError> {
    let meta = std::fs::metadata(path).map_err(LoadError::File)?;
    if meta.is_dir() {
        return Err(LoadError::IsDirectory);
    }
    let mut file = File::open(path).map_err(LoadError::File)?;
    if meta.len() > MAX_BYTES {
        return Err(LoadError::TooLarge);
    }
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut head = Vec::new();
    (&mut file).take(IMAGE_SNIFF).read_to_end(&mut head).map_err(LoadError::File)?;
    if let Some(image) = image_file(&canonical, &head, meta.len())? {
        return Ok(LoadedFile { path: canonical, text: String::new(), lossy: false, image: Some(image) });
    }
    let mut bytes = head;
    bytes.extend(read_limited(&mut file)?);
    if bytes.len() as u64 > MAX_BYTES {
        return Err(LoadError::TooLarge);
    }
    let (text, lossy) = decode(bytes)?;
    Ok(LoadedFile { path: canonical, text, lossy, image: None })
}

/// The image at `path`, if `head` (its first bytes) starts like one the
/// viewer shows and its header reads. Only the header is read, so this is
/// cheap whatever the image's size.
fn image_file(path: &Path, head: &[u8], bytes: u64) -> Result<Option<ImageFile>, LoadError> {
    let Some((format, name)) = image::guess_format(head).ok().and_then(|f| Some((f, image_format_name(f)?))) else {
        return Ok(None);
    };
    let Ok(file) = File::open(path) else { return Ok(None) };
    let mut reader = image::ImageReader::with_format(io::BufReader::new(file), format);
    // The crate's memory limit would reject a large image as unreadable;
    // the side limit below says why instead.
    reader.no_limits();
    // A file that only starts like an image (`BM` for BMP) is text after all.
    let Ok((width, height)) = reader.into_dimensions() else { return Ok(None) };
    if width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE {
        return Err(LoadError::ImageTooLarge);
    }
    Ok(Some(ImageFile { path: path.to_path_buf(), format: name, width, height, bytes }))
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
        let gone = |path: &Path| load_path(path).unwrap_err().is_not_found();
        assert!(gone(&dir.0.join("missing.rs")));
        assert!(gone(&blocker.join("below.rs")), "a directory above became a file");
        assert!(!gone(&dir.0), "a directory");
        assert!(!gone(&dir.file("b.bin", b"\0\x01")), "binary");
    }

    #[test]
    fn missing_file() {
        let err = load_path(Path::new("/definitely/not/here.rs")).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert_eq!(err.to_string(), "No such file or directory");
    }

    #[test]
    fn directory() {
        let dir = TempDir::new("dir");
        let err = load_path(&dir.0).unwrap_err();
        assert!(matches!(err, LoadError::IsDirectory));
        assert_eq!(err.exit_code(), 1);
    }

    #[test]
    fn empty_file_is_allowed() {
        let dir = TempDir::new("empty");
        let p = dir.file("empty.rs", b"");
        let f = load_path(&p).unwrap();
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
        let err = load_path(&p).unwrap_err();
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
        let f = load_path(&p).unwrap();
        assert_eq!(f.first_line(), "#!/bin/sh");
        assert_eq!(f.line_count(), 3);
    }

    #[test]
    fn images_are_read_by_their_header() {
        let dir = TempDir::new("image");
        let p = dir.0.join("pic.png");
        image::RgbImage::new(3, 2).save(&p).unwrap();
        let f = load_path(&p).unwrap();
        assert_eq!(f.text, "");
        let image = f.image.expect("an image");
        assert_eq!((image.format, image.width, image.height), ("PNG", 3, 2));
        assert_eq!(image.bytes, std::fs::metadata(&p).unwrap().len());
        assert!(image.path.is_absolute());
        // The extension doesn't matter, only the bytes.
        let renamed = dir.0.join("pic.txt");
        std::fs::rename(&p, &renamed).unwrap();
        assert!(load_path(&renamed).unwrap().image.is_some());
    }

    #[test]
    fn text_that_starts_like_an_image_is_text() {
        let dir = TempDir::new("bm");
        // `BM` starts a BMP.
        let f = load_path(&dir.file("notes.txt", b"BMW notes\nline two\n")).unwrap();
        assert!(f.image.is_none());
        assert_eq!(f.text, "BMW notes\nline two\n");
    }

    #[test]
    fn huge_images_are_refused() {
        // A PNG header claiming 20000 x 20000 pixels, and a scrap of data.
        fn crc32(bytes: &[u8]) -> u32 {
            let mut crc = !0u32;
            for &b in bytes {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            !crc
        }
        fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
            let mut out = (data.len() as u32).to_be_bytes().to_vec();
            let body = [kind, data].concat();
            out.extend(&body);
            out.extend(crc32(&body).to_be_bytes());
            out
        }
        let mut ihdr = 20000u32.to_be_bytes().to_vec();
        ihdr.extend(20000u32.to_be_bytes());
        ihdr.extend([8, 2, 0, 0, 0]);
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend(chunk(b"IHDR", &ihdr));
        bytes.extend(chunk(b"IDAT", &[0; 8]));
        bytes.extend(chunk(b"IEND", &[]));
        let dir = TempDir::new("huge");
        let err = load_path(&dir.file("huge.png", &bytes)).unwrap_err();
        assert!(matches!(err, LoadError::ImageTooLarge), "{err:?}");
        assert_eq!(err.exit_code(), 3);
        assert_eq!(err.to_string(), "image too large to show (limit is 16384 pixels a side)");
    }

    #[test]
    fn image_status() {
        let image = |bytes| ImageFile { path: PathBuf::new(), format: "PNG", width: 1920, height: 1080, bytes };
        assert_eq!(image(348_000).status(), "PNG · 1920×1080 · 340 KB");
        assert_eq!(image(1).status(), "PNG · 1920×1080 · 1 byte");
        assert_eq!(image(512).status(), "PNG · 1920×1080 · 512 bytes");
        assert_eq!(image(2_500_000).status(), "PNG · 1920×1080 · 2.4 MB");
    }

    #[cfg(unix)]
    #[test]
    fn permission_denied() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("perm");
        let p = dir.file("secret.rs", b"x");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = load_path(&p);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        // Root can read anything; only assert when the open actually failed.
        if let Err(err) = result {
            assert_eq!(err.exit_code(), 1);
            assert_eq!(err.to_string(), "Permission denied");
        }
    }
}
