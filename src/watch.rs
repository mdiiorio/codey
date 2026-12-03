//! Watching the directory for changes on disk. No GPUI dependency.
//!
//! One recursive watch (FSEvents on macOS) covers the listed directory, plus
//! the git directory when it lies outside it, as it does for a subdirectory
//! or a worktree. The watcher only forwards paths. [`Classifier`] decides what
//! each one means for the window: the open file to read again, the All list
//! to list again, or the Changed list to read from git again.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};

/// What the watcher sends: changed paths, absolute.
pub enum Batch {
    Paths(Vec<PathBuf>),
    /// Events were dropped (FSEvents' "must scan subdirectories"):
    /// anything may have changed.
    Rescan,
}

/// Start watching `root` recursively and `git_dir` (if outside `root`) on its
/// own. Watching stops when the returned watcher is dropped.
pub fn start(root: &Path, git_dir: Option<&Path>) -> notify::Result<(RecommendedWatcher, UnboundedReceiver<Batch>)> {
    let (tx, rx) = unbounded();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| send(&tx, event))?;
    watcher.watch(root, RecursiveMode::Recursive)?;
    if let Some(git_dir) = git_dir.filter(|g| !g.starts_with(root)) {
        // `index` and `HEAD` sit directly inside it; the rest doesn't matter.
        watcher.watch(git_dir, RecursiveMode::NonRecursive)?;
    }
    Ok((watcher, rx))
}

fn send(tx: &UnboundedSender<Batch>, event: notify::Result<notify::Event>) {
    let batch = match event {
        Ok(event) if event.need_rescan() => Batch::Rescan,
        Ok(event) if event.kind.is_access() => return,
        Ok(event) => Batch::Paths(event.paths),
        Err(_) => Batch::Rescan,
    };
    // Fails only once the window has gone.
    let _ = tx.unbounded_send(batch);
}

/// What a set of changed paths calls for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effect {
    /// Read the open file again (its text, or its marks after a commit).
    pub file: bool,
    /// List the directory again: a file appeared or went, or a `.gitignore`
    /// changed.
    pub tree: bool,
    /// Read the changed list from git again.
    pub changed: bool,
}

impl Effect {
    pub const ALL: Effect = Effect { file: true, tree: true, changed: true };

    pub fn any(self) -> bool {
        self.file || self.tree || self.changed
    }
}

impl std::ops::BitOrAssign for Effect {
    fn bitor_assign(&mut self, rhs: Self) {
        self.file |= rhs.file;
        self.tree |= rhs.tree;
        self.changed |= rhs.changed;
    }
}

/// Sorts changed paths into [`Effect`]s, against the listing the window shows.
pub struct Classifier {
    /// The listed directory, canonical (FSEvents reports paths without symlinks).
    root: PathBuf,
    /// The git directory, canonical; `None` outside a repository.
    git_dir: Option<PathBuf>,
    /// Ignored directories under `root`, relative, each ending in `/`.
    ignored: Vec<String>,
    /// The listed files and the directories above them, relative to `root`.
    files: HashSet<String>,
    dirs: HashSet<String>,
    /// The listing was cut off, so a file missing from it may just be past
    /// the cutoff.
    truncated: bool,
    /// Paths that looked new, but listing again didn't list them: ignored
    /// files outside an ignored directory, empty directories. Passed over
    /// until a `.gitignore` changes, so a log file being written doesn't list
    /// the directory again on every write.
    unlisted: HashSet<String>,
    /// Paths that looked new since the last [`Classifier::settle`].
    suspects: Vec<String>,
}

impl Classifier {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            git_dir: None,
            ignored: Vec::new(),
            files: HashSet::new(),
            dirs: HashSet::new(),
            truncated: false,
            unlisted: HashSet::new(),
            suspects: Vec::new(),
        }
    }

    /// The repository's git directory and ignored directories; `None` and
    /// nothing outside a repository.
    pub fn set_git(&mut self, git_dir: Option<PathBuf>, ignored: Vec<String>) {
        self.git_dir = git_dir;
        self.ignored = ignored;
    }

    pub fn git_dir(&self) -> Option<&Path> {
        self.git_dir.as_deref()
    }

    /// After the listing was read again because of the paths classified since
    /// the last call: `changed` says whether it differed.
    pub fn settle(&mut self, changed: bool) {
        if !changed {
            self.unlisted.extend(self.suspects.drain(..));
        }
        self.suspects.clear();
    }

    /// The files the window lists now, relative to `root`.
    pub fn set_files(&mut self, files: &[String], truncated: bool) {
        self.dirs.clear();
        for file in files {
            let mut path = file.as_str();
            while let Some((parent, _)) = path.rsplit_once('/') {
                if !self.dirs.insert(parent.to_string()) {
                    break; // Its parents are in already.
                }
                path = parent;
            }
        }
        self.files = files.iter().cloned().collect();
        self.truncated = truncated;
    }

    /// Ignored directories, queried again (a new `target/`, say).
    pub fn set_ignored(&mut self, ignored: Vec<String>) {
        self.ignored = ignored;
    }

    /// What the change at `path` (absolute) calls for, with `open` the open
    /// file relative to `root`. Stats `path` when it could be a file or
    /// directory appearing or going.
    pub fn classify(&mut self, path: &Path, open: Option<&str>) -> Effect {
        if let Some(git_dir) = &self.git_dir {
            if let Ok(rel) = path.strip_prefix(git_dir) {
                // Staging, committing or switching branches: the changed list
                // and the open file's marks against `HEAD`.
                let state = rel == Path::new("index") || rel == Path::new("HEAD");
                return Effect { file: state, tree: false, changed: state };
            }
        }
        let Ok(rel) = path.strip_prefix(&self.root) else { return Effect::default() };
        if rel.components().any(|c| c.as_os_str() == ".git") {
            return Effect::default();
        }
        let Some(rel) = rel.to_str().map(|s| s.replace(std::path::MAIN_SEPARATOR, "/")) else {
            return Effect::default();
        };
        if open == Some(rel.as_str()) {
            return Effect::ALL;
        }
        if self.ignored.iter().any(|dir| rel.starts_with(dir.as_str()) || dir.strip_suffix('/') == Some(rel.as_str())) {
            return Effect::default();
        }
        if rel.is_empty() {
            // The directory itself.
            return Effect { file: false, tree: true, changed: true };
        }
        if rel == ".gitignore" || rel.ends_with("/.gitignore") {
            self.unlisted.clear();
            return Effect { file: false, tree: true, changed: true };
        }
        let tree = self.listing_differs(path, &rel);
        Effect { file: false, tree, changed: true }
    }

    /// The file or directory at `path` appeared or went since the listing.
    fn listing_differs(&mut self, path: &Path, rel: &str) -> bool {
        let new = match std::fs::metadata(path) {
            Ok(meta) if meta.is_file() => !self.files.contains(rel) && !self.truncated,
            // A new directory shows once it has a file, which has its own
            // event, but a directory moved in brings its files without one.
            Ok(meta) if meta.is_dir() => !self.dirs.contains(rel) && !self.files.contains(rel),
            Ok(_) => false,
            Err(_) => return self.files.contains(rel) || self.dirs.contains(rel),
        };
        if !new || self.unlisted.contains(rel) {
            return false;
        }
        self.suspects.push(rel.to_string());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);
    impl Dir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("codey-watch-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Dir(std::fs::canonicalize(&p).unwrap())
        }
        fn write(&self, rel: &str) {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const NONE: Effect = Effect { file: false, tree: false, changed: false };
    const CHANGED: Effect = Effect { file: false, tree: false, changed: true };
    const TREE: Effect = Effect { file: false, tree: true, changed: true };

    #[test]
    fn sorts_changes() {
        let dir = Dir::new("classify");
        let root = &dir.0;
        let git = root.join(".git");
        for f in ["src/a.rs", "src/b.rs", "README", "target/debug/out", "new.rs", "moved/x.rs", ".gitignore"] {
            dir.write(f);
        }
        std::fs::create_dir_all(root.join("empty")).unwrap();
        let mut c = Classifier::new(root.clone());
        c.set_files(&["src/a.rs".into(), "src/b.rs".into(), "README".into(), "gone.rs".into(), "old/y.rs".into()], false);
        c.set_git(Some(git.clone()), vec!["target/".into()]);
        let open = Some("src/a.rs");

        assert_eq!(c.classify(&root.join("src/a.rs"), open), Effect::ALL);
        // Edited, not added or removed: only the changed list.
        assert_eq!(c.classify(&root.join("src/b.rs"), open), CHANGED);
        assert_eq!(c.classify(&root.join("src"), open), CHANGED);
        // Appeared or went.
        assert_eq!(c.classify(&root.join("new.rs"), open), TREE);
        assert_eq!(c.classify(&root.join("gone.rs"), open), TREE);
        assert_eq!(c.classify(&root.join("old"), open), TREE);
        assert_eq!(c.classify(&root.join("moved"), open), TREE);
        // An empty directory isn't listed, and nothing in it is yet.
        assert_eq!(c.classify(&root.join("empty"), open), TREE);
        assert_eq!(c.classify(&root.join(".gitignore"), open), TREE);
        // Ignored, inside `.git`, or outside the directory.
        assert_eq!(c.classify(&root.join("target/debug/out"), open), NONE);
        assert_eq!(c.classify(&root.join("target"), open), NONE);
        assert_eq!(c.classify(&root.join(".git/objects/ab/cdef"), open), NONE);
        assert_eq!(c.classify(Path::new("/elsewhere/a.rs"), open), NONE);
        // The git directory's state files.
        let state = Effect { file: true, tree: false, changed: true };
        assert_eq!(c.classify(&git.join("index"), open), state);
        assert_eq!(c.classify(&git.join("HEAD"), open), state);
        assert_eq!(c.classify(&git.join("index.lock"), open), NONE);
        assert_eq!(c.classify(&git.join("refs/heads/main"), open), NONE);
        // The open file, even when ignored.
        assert_eq!(c.classify(&root.join("target/debug/out"), Some("target/debug/out")), Effect::ALL);
    }

    #[test]
    fn truncated_listing_ignores_unknown_files() {
        let dir = Dir::new("truncated");
        dir.write("late.rs");
        let mut c = Classifier::new(dir.0.clone());
        c.set_files(&["early.rs".into()], true);
        assert_eq!(c.classify(&dir.0.join("late.rs"), None), CHANGED);
        // A listed file going still counts.
        assert_eq!(c.classify(&dir.0.join("early.rs"), None), TREE);
    }

    #[test]
    fn unlisted_paths_are_passed_over_until_a_gitignore_changes() {
        let dir = Dir::new("unlisted");
        dir.write("app.log");
        dir.write("new.rs");
        let mut c = Classifier::new(dir.0.clone());
        c.set_files(&[], false);
        assert_eq!(c.classify(&dir.0.join("app.log"), None), TREE);
        // Listing again found nothing new: it's ignored.
        c.settle(false);
        assert_eq!(c.classify(&dir.0.join("app.log"), None), CHANGED);
        // A listing that changed teaches nothing.
        assert_eq!(c.classify(&dir.0.join("new.rs"), None), TREE);
        c.settle(true);
        assert_eq!(c.classify(&dir.0.join("new.rs"), None), TREE);
        c.settle(true);
        assert_eq!(c.classify(&dir.0.join(".gitignore"), None), TREE);
        assert_eq!(c.classify(&dir.0.join("app.log"), None), TREE);
    }
}
