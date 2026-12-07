//! From a path on the command line (or a URL the app was given) to what a
//! window shows. The command line resolves and checks a request before
//! handing it on, so every error reaches the terminal with its exit code;
//! the app builds the window's config from it.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use crate::file::{self, LoadError, LoadedFile};
use crate::handoff::Request;
use crate::config::{self, DirConfig, ViewerConfig};
use crate::{diff, dir, git, language};

/// A message for stderr, and the exit code to go with it.
#[derive(Debug)]
pub struct Failure {
    pub message: String,
    pub code: u8,
}

impl Failure {
    fn new(message: impl Into<String>, code: u8) -> Self {
        Self { message: message.into(), code }
    }
}

/// Why the app couldn't open what it was asked for. Each keeps the path it
/// is about, for the message, and its cause.
#[derive(Debug)]
pub enum OpenError {
    /// The path given doesn't resolve.
    Path(PathBuf, io::Error),
    /// The directory can't be listed.
    Dir(PathBuf, dir::DirError),
    /// The file asked for (relative to the directory) can't be shown.
    File(String, LoadError),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpenError::Path(path, err) => write!(f, "{}: {err}", path.display()),
            OpenError::Dir(dir, err) => write!(f, "{}: {err}", dir.display()),
            OpenError::File(rel, err) => write!(f, "{rel}: {err}"),
        }
    }
}

impl std::error::Error for OpenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            OpenError::Path(_, err) => Some(err),
            OpenError::Dir(_, err) => Some(err),
            OpenError::File(_, err) => Some(err),
        }
    }
}

/// A request, checked, and the file it opens if that was loaded to check
/// it (so a window opened in this process doesn't read it twice).
pub struct Resolved {
    pub request: Request,
    pub start: Option<ViewerConfig>,
}

/// `--lang` as a request carries it.
pub fn lang_name(lang: Option<Option<&'static str>>) -> Option<String> {
    lang.map(|l| l.unwrap_or("plain").to_string())
}

fn parse_lang(name: &Option<String>) -> Option<Option<&'static str>> {
    name.as_deref().and_then(|n| language::parse_lang(n).ok())
}

/// `codey PATH`: a directory, or a file in its repository's tree.
pub fn resolve_path(path: &Path, line: Option<u32>, lang: Option<String>) -> Result<Resolved, Failure> {
    if path.is_dir() {
        // Messages show the path as typed.
        check_dir(path)?;
        let dir = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let request = Request { dir, file: None, line: None, diff: false, lang };
        return Ok(Resolved { request, start: None });
    }
    let (canonical, loaded) = load(path, &path.to_string_lossy())?;
    let config = viewer_config(loaded, parse_lang(&lang), line);
    let (dir, rel) = file_root(&canonical);
    check_dir(&dir)?;
    let request = Request { dir, file: Some(rel), line, diff: false, lang };
    Ok(Resolved { request, start: Some(config) })
}

/// `codey --diff [PATH]`: a directory opens at its first changed file, a
/// file with its diff shown.
pub fn resolve_diff(path: &Path, lang: Option<String>) -> Result<Resolved, Failure> {
    let fail = |err: git::GitError| Failure::new(err.to_string(), err.exit_code() as u8);
    let parsed = parse_lang(&lang);
    if path.is_dir() {
        let changed = dir::changed(path).map_err(fail)?;
        let files = dir::file_paths(&changed.nodes);
        if files.is_empty() {
            return Err(fail(git::GitError::NoChanges));
        }
        // The first file, in the tree's order, that can be shown and still
        // differs from `HEAD`.
        let start = files.into_iter().find_map(|rel| {
            let config = load_rel(path, &rel, parsed, None).ok()?;
            let changed = config.marks.as_ref().is_some_and(|m| !m.is_empty());
            changed.then_some((rel, config))
        });
        let Some((rel, config)) = start else { return Err(fail(git::GitError::NothingShowable)) };
        check_dir(path)?;
        let dir = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let request = Request { dir, file: Some(rel), line: None, diff: true, lang };
        return Ok(Resolved { request, start: Some(config) });
    }
    let (canonical, loaded) = load(path, &path.to_string_lossy())?;
    let config = viewer_config(loaded, parsed, None);
    match &config.marks {
        None => {
            // Say why: outside a repository, git missing, or an ignored file.
            let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            return Err(fail(git::repo_root(dir).err().unwrap_or(git::GitError::NoChanges)));
        }
        Some(marks) if marks.is_empty() => return Err(fail(git::GitError::NoChanges)),
        Some(_) => {}
    }
    let (dir, rel) = file_root(&canonical);
    check_dir(&dir)?;
    let request = Request { dir, file: Some(rel), line: None, diff: true, lang };
    Ok(Resolved { request, start: Some(config) })
}

/// A path the app was given by Finder or the Dock, as a request. Nothing is
/// loaded: the window does that.
pub fn request_for_path(path: &Path) -> Result<Request, OpenError> {
    let canonical = std::fs::canonicalize(path).map_err(|e| OpenError::Path(path.to_path_buf(), e))?;
    if canonical.is_dir() {
        return Ok(Request { dir: canonical, file: None, line: None, diff: false, lang: None });
    }
    let (dir, rel) = file_root(&canonical);
    Ok(Request { dir, file: Some(rel), line: None, diff: false, lang: None })
}

fn load(path: &Path, name: &str) -> Result<(PathBuf, LoadedFile), Failure> {
    let loaded = file::load_path(path, name).map_err(|err| Failure::new(format!("{}: {err}", path.display()), err.exit_code() as u8))?;
    Ok((loaded.path.clone(), loaded))
}

/// What `dir::list` would fail on, without listing.
fn check_dir(dir: &Path) -> Result<(), Failure> {
    dir::check(dir).map_err(|err| Failure::new(format!("{}: {err}", dir.display()), 1))
}

/// The directory to list for the file at `path` (canonical), and the file's
/// path relative to it with `/` separators.
pub fn file_root(path: &Path) -> (PathBuf, String) {
    let parent = path.parent().unwrap_or(Path::new("/"));
    let root = git::repo_root(parent).ok().filter(|root| path.starts_with(root)).unwrap_or_else(|| parent.to_path_buf());
    let rel = path.strip_prefix(&root).unwrap_or(path);
    let rel: Vec<_> = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect();
    (root, rel.join("/"))
}

/// The file `rel` under `root`, for a window listing `root`. A file gone
/// from the working tree that `HEAD` has is shown as its `HEAD` version,
/// marked as removed.
fn load_rel(root: &Path, rel: &str, lang: Option<Option<&'static str>>, line: Option<u32>) -> Result<ViewerConfig, LoadError> {
    let path = root.join(rel);
    let err = match file::load_path(&path, rel) {
        Ok(loaded) => return Ok(viewer_config(loaded, lang, line)),
        Err(err) => err,
    };
    // Only for a file that is really gone, not one that can't be read.
    if path.symlink_metadata().is_ok() {
        return Err(err);
    }
    let Some((text, lossy)) = git::deleted_text(&path) else { return Err(err) };
    let loaded = LoadedFile { name: rel.to_string(), path, text, lossy };
    Ok(config_with_base(loaded, lang, line, Gone::Deleted))
}

/// Whether a file is on disk or only in `HEAD`.
enum Gone {
    /// On disk: compare it with `HEAD`.
    OnDisk,
    /// Deleted: the loaded text is its `HEAD` version.
    Deleted,
}

/// Everything the window shows for one loaded file.
pub fn viewer_config(loaded: LoadedFile, lang: Option<Option<&'static str>>, initial_line: Option<u32>) -> ViewerConfig {
    config_with_base(loaded, lang, initial_line, Gone::OnDisk)
}

fn config_with_base(loaded: LoadedFile, lang: Option<Option<&'static str>>, initial_line: Option<u32>, gone: Gone) -> ViewerConfig {
    let detected = language::detect(Some(&loaded.path), loaded.first_line(), lang);
    let line_count = loaded.line_count();
    let too_large = language::too_large_to_highlight(loaded.text.len(), line_count);
    let deleted = matches!(gone, Gone::Deleted);
    let (base, marks, line_diff) = if deleted {
        (Some(loaded.text.clone()), Some(diff::removed_marks(&loaded.text)), None)
    } else {
        let base = git::head_text(&loaded.path);
        let line_diff = base.as_deref().map(|base| diff::line_diff(base, &loaded.text));
        let marks = line_diff.as_ref().map(|d| diff::marks(d, &loaded.text));
        (base, marks, line_diff)
    };
    ViewerConfig {
        title: window_title(&loaded, too_large, false, deleted),
        diff_title: window_title(&loaded, too_large, true, deleted),
        deleted,
        base,
        language: if too_large { None } else { detected },
        language_display: language::display_name(detected),
        line_count,
        lossy: loaded.lossy,
        highlighting_off: too_large && detected.is_some(),
        initial_line,
        marks,
        line_diff,
        text: loaded.text,
    }
}

/// A window's config for `request`: the directory listed, and its file
/// loaded unless `start` already holds it. Off the main thread in the app.
pub fn dir_config(request: Request, start: Option<ViewerConfig>) -> Result<DirConfig, OpenError> {
    let Request { dir: root, file, line, diff, lang } = request;
    let lang = parse_lang(&lang);
    let listing = dir::list(&root).map_err(|err| OpenError::Dir(root.clone(), err))?;
    let start = match (file, start) {
        (Some(rel), Some(config)) => Some(config::Start { path: rel, file: config, diff }),
        (Some(rel), None) => {
            let file = load_rel(&root, &rel, lang, line).map_err(|e| OpenError::File(rel.clone(), e))?;
            Some(config::Start { path: rel, file, diff })
        }
        (None, _) => None,
    };
    let title = dir_title(&root);
    let status = dir_status(&listing);
    // Read again each time the changed-files tab is shown.
    // `R` in the tree lists the directory again.
    let reload_root = root.clone();
    let reload = move || {
        let listing = dir::list(&reload_root)?;
        let status = dir_status(&listing);
        Ok(config::Relisting { status, truncated: listing.truncated, nodes: listing.nodes })
    };
    let changed_root = root.clone();
    let changed = move || dir::changed(&changed_root);
    let load_root = root.clone();
    let load = move |rel: &str| load_rel(&load_root, rel, lang, None);
    Ok(DirConfig {
        title,
        status,
        root,
        truncated: listing.truncated,
        nodes: listing.nodes,
        load: std::sync::Arc::new(load),
        reload: std::sync::Arc::new(reload),
        changed: std::sync::Arc::new(changed),
        start,
    })
}

/// `codey — ~/src`.
fn dir_title(root: &Path) -> String {
    let name = root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned());
    match root.parent() {
        Some(parent) => format!("{name} — {}", tildify(parent)),
        None => name,
    }
}

/// `128 files · ignored files hidden`, plus a note when the listing was cut short.
fn dir_status(listing: &dir::Listing) -> String {
    let n = listing.file_count;
    let mut s = format!("{n} {}", if n == 1 { "file" } else { "files" });
    if listing.truncated {
        s = format!("first {s} shown");
    }
    if listing.from_git {
        s.push_str(" · ignored files hidden");
    }
    s
}

/// `main.rs — ~/src/codey/src`, plus `— diff` with `diff`, plus notes.
fn window_title(f: &LoadedFile, too_large: bool, diff: bool, deleted: bool) -> String {
    let name = f.path.file_name().map_or_else(|| f.name.clone(), |n| n.to_string_lossy().into_owned());
    let mut title = match f.path.parent() {
        Some(parent) => format!("{name} — {}", tildify(parent)),
        None => name,
    };
    if diff {
        title.push_str(" — diff");
    }
    if deleted {
        title.push_str(" — (deleted)");
    }
    if f.lossy {
        title.push_str(" — (invalid UTF-8)");
    }
    if too_large {
        title.push_str(" — (highlighting off: large file)");
    }
    title
}

fn tildify(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() {
            "~".into()
        } else {
            format!("~/{}", rest.display())
        };
    }
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_errors_keep_the_path_and_the_cause() {
        use std::error::Error as _;
        let tmp = std::env::temp_dir().join(format!("codey-test-open-errors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("b.bin"), b"\0\x01").unwrap();
        let request = |dir: &Path, file: Option<&str>| Request { dir: dir.to_path_buf(), file: file.map(String::from), line: None, diff: false, lang: None };

        let missing = tmp.join("missing");
        let err = dir_config(request(&missing, None), None).err().unwrap();
        assert!(matches!(err, OpenError::Dir(..)), "{err:?}");
        assert_eq!(err.to_string(), format!("{}: No such file or directory", missing.display()));
        assert!(err.source().is_some());

        let err = dir_config(request(&tmp, Some("b.bin")), None).err().unwrap();
        assert!(matches!(err, OpenError::File(ref rel, LoadError::Binary) if rel == "b.bin"), "{err:?}");
        assert_eq!(err.to_string(), "b.bin: binary file not shown");

        let err = request_for_path(&missing).unwrap_err();
        assert!(matches!(err, OpenError::Path(..)), "{err:?}");
        assert!(err.to_string().starts_with(&format!("{}: ", missing.display())), "{err}");

        // The window's loader says a file is gone rather than unreadable.
        let config = dir_config(request(&tmp, None), None).unwrap();
        assert!((config.load)("never-there.rs").err().unwrap().is_not_found());
        assert!(!(config.load)("b.bin").err().unwrap().is_not_found());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn title_format() {
        let home = std::env::var("HOME").unwrap();
        let f = LoadedFile {
            name: "main.rs".into(),
            path: PathBuf::from(format!("{home}/src/codey/src/main.rs")),
            text: String::new(),
            lossy: true,
        };
        assert_eq!(window_title(&f, false, false, false), "main.rs — ~/src/codey/src — (invalid UTF-8)");
        assert_eq!(window_title(&f, false, true, true), "main.rs — ~/src/codey/src — diff — (deleted) — (invalid UTF-8)");
    }

    #[test]
    fn file_root_is_the_repository_or_the_directory() {
        let tmp = std::env::temp_dir().join(format!("codey-test-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("repo/src")).unwrap();
        std::fs::create_dir_all(tmp.join("plain")).unwrap();
        let tmp = std::fs::canonicalize(&tmp).unwrap();
        let git = std::process::Command::new("git").arg("init").arg("-q").current_dir(tmp.join("repo")).status();
        if git.is_ok_and(|s| s.success()) {
            let (root, rel) = file_root(&tmp.join("repo/src/a.rs"));
            assert_eq!((root, rel.as_str()), (tmp.join("repo"), "src/a.rs"));
        }
        // Outside a repository (assuming the temp directory isn't in one).
        if git::repo_root(&tmp).is_err() {
            let (root, rel) = file_root(&tmp.join("plain/b.rs"));
            assert_eq!((root, rel.as_str()), (tmp.join("plain"), "b.rs"));
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn lang_names_round_trip() {
        assert_eq!(lang_name(Some(None)).as_deref(), Some("plain"));
        assert_eq!(parse_lang(&lang_name(Some(None))), Some(None));
        assert_eq!(parse_lang(&lang_name(Some(Some("rust")))), Some(Some("rust")));
        assert_eq!(parse_lang(&None), None);
    }
}
