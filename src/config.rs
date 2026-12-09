//! What a window is opened with: a loaded file, a directory's listing and
//! the loaders that read them again. Plain data, built by `open.rs` and
//! shown by `viewer`. No GPUI dependency.

use std::sync::Arc;

use crate::dir::{self, DirError};
use crate::diff;
use crate::file::LoadError;
use crate::git::GitError;

pub struct ViewerConfig {
    pub text: String,
    /// Highlighter id; `None` is plain text.
    pub language: Option<&'static str>,
    pub language_display: &'static str,
    pub line_count: usize,
    pub lossy: bool,
    /// A language was detected but the file is over the highlighting cutoff.
    pub highlighting_off: bool,
    /// 1-based line to scroll to.
    pub initial_line: Option<u32>,
    /// Changes against `HEAD` for the gutter; `None` outside git (or for an
    /// ignored file), which leaves the gutter without the marks' strip.
    pub marks: Option<Vec<diff::Mark>>,
    /// The line diff from `base` to `text` that `marks` came from, kept so the
    /// diff pane (⌘D) doesn't diff the file again. `None` when `marks` is, and
    /// for a deleted file.
    pub line_diff: Option<diff::LineDiff>,
    /// The file's `HEAD` version, which the diff pane (⌘D) compares it
    /// with; `None` when `marks` is.
    pub base: Option<String>,
    /// The file is gone from the working tree: `text` is its `HEAD` version
    /// (the same as `base`), marked as removed, and the diff pane compares it
    /// with nothing.
    pub deleted: bool,
    /// The file is an image, shown as a picture instead of the editor;
    /// `text` is empty.
    pub image: Option<crate::file::ImageFile>,
}

impl ViewerConfig {
    /// `Rust · 184 lines · UTF-8`, plus notes.
    pub fn status(&self) -> String {
        if let Some(image) = &self.image {
            return image.status();
        }
        let mut status = format!(
            "{} · {} {}",
            self.language_display,
            self.line_count,
            if self.line_count == 1 { "line" } else { "lines" }
        );
        status.push_str(if self.lossy { " · UTF-8 (lossy)" } else { " · UTF-8" });
        if self.highlighting_off {
            status.push_str(" · highlighting off (large file)");
        }
        if self.deleted {
            status.push_str(" · deleted");
        }
        status
    }
}

/// Loads a file by its path relative to the directory. The loaders are
/// `Send + Sync` so the watcher can run them off the main thread.
pub type LoadFile = Arc<dyn Fn(&str) -> Result<ViewerConfig, LoadError> + Send + Sync>;

/// A listing of the directory, as the window shows it.
pub struct Relisting {
    pub nodes: Vec<dir::Node>,
    /// Status bar text while no file is shown.
    pub status: String,
    /// It was cut off at `dir::MAX_FILES`.
    pub truncated: bool,
}

/// Lists the directory again.
pub type ReloadDir = Arc<dyn Fn() -> Result<Relisting, DirError> + Send + Sync>;

/// Lists the changed files under the directory, or says why it can't.
pub type LoadChanged = Arc<dyn Fn() -> Result<dir::Changed, GitError> + Send + Sync>;

pub struct DirConfig {
    /// Window title while no file is shown.
    pub title: String,
    /// Status bar text while no file is shown.
    pub status: String,
    /// The listed directory, canonical: the watcher's root.
    pub root: std::path::PathBuf,
    pub nodes: Vec<dir::Node>,
    /// The listing was cut off at `dir::MAX_FILES`.
    pub truncated: bool,
    pub load: LoadFile,
    pub reload: ReloadDir,
    pub changed: LoadChanged,
    /// A file to open at launch: `codey FILE`, or `--diff`.
    pub start: Option<Start>,
}

/// A file, already loaded, to open and select at launch.
pub struct Start {
    /// Relative to the directory, with `/` separators.
    pub path: String,
    pub file: ViewerConfig,
    /// Show it in the diff pane, at its first change.
    pub diff: bool,
}
