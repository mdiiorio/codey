//! Listing the files under a directory as a tree. No GPUI dependency.
//!
//! In a git repository the files come from git, so ignored files are left
//! out. Anywhere else the directory is walked, skipping `.git`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::io;
use std::path::Path;

use crate::git::{self, ChangeKind, GitError};

/// Most files a listing holds; the rest are dropped and `truncated` is set.
pub const MAX_FILES: usize = 20_000;

/// A file or a directory. Directories always have at least one child, so an
/// empty directory is not listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    /// Path relative to the listed directory, with `/` separators.
    pub path: String,
    pub children: Vec<Node>,
}

#[derive(Debug)]
pub struct Listing {
    /// Directories first, then files, each sorted by name ignoring case.
    pub nodes: Vec<Node>,
    pub file_count: usize,
    /// There were more than `MAX_FILES` files.
    pub truncated: bool,
    /// The files came from git, so ignored files are left out.
    pub from_git: bool,
}

#[derive(Debug)]
pub struct DirError(io::Error);

impl fmt::Display for DirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.kind() {
            io::ErrorKind::NotFound => f.write_str("No such file or directory"),
            io::ErrorKind::PermissionDenied => f.write_str("Permission denied"),
            _ => write!(f, "{}", self.0),
        }
    }
}

impl std::error::Error for DirError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// Whether `list` can read `dir` itself, without listing it.
pub fn check(dir: &Path) -> Result<(), DirError> {
    std::fs::read_dir(dir).map(drop).map_err(DirError)
}

/// List the files under `dir`.
pub fn list(dir: &Path) -> Result<Listing, DirError> {
    // Fail here if the directory itself can't be read; deeper errors are skipped.
    check(dir)?;

    let (mut paths, from_git) = match git::list_files(dir) {
        Ok(paths) => (existing_files(dir, paths), true),
        Err(_) => (walk(dir), false),
    };
    paths.sort();
    paths.dedup();
    let truncated = paths.len() > MAX_FILES;
    paths.truncate(MAX_FILES);
    Ok(Listing { file_count: paths.len(), nodes: build(&paths), truncated, from_git })
}

/// The changed files under a directory, as a tree.
#[derive(Debug, Default)]
pub struct Changed {
    pub nodes: Vec<Node>,
    /// One letter per file path: `M` modified, `A` added, `R` renamed, `D`
    /// deleted, `U` untracked.
    pub marks: HashMap<String, char>,
}

/// The files of a tree in the order it lists them, for stepping from one
/// file to the next. A node without children is a file.
pub fn file_paths(nodes: &[Node]) -> Vec<String> {
    let mut out = Vec::new();
    for node in nodes {
        if node.children.is_empty() {
            out.push(node.path.clone());
        } else {
            out.extend(file_paths(&node.children));
        }
    }
    out
}

/// The files under `dir` that differ from `HEAD`, deleted ones included,
/// plus untracked files that aren't ignored.
pub fn changed(dir: &Path) -> Result<Changed, GitError> {
    // git reports paths from the repository root, which it gives without symlinks.
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let root = git::repo_root(&dir)?;
    let mut marks = HashMap::new();
    for change in git::changed_files(&root, &dir, Some(Path::new(".")))? {
        let mark = match change.kind {
            ChangeKind::Deleted => 'D',
            ChangeKind::Modified => 'M',
            ChangeKind::Added => 'A',
            ChangeKind::Renamed => 'R',
            ChangeKind::Untracked => 'U',
        };
        let abs = root.join(change.path());
        let Ok(rel) = abs.strip_prefix(&dir) else { continue };
        let rel: Vec<_> = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect();
        marks.insert(rel.join("/"), mark);
    }
    let mut paths: Vec<String> = marks.keys().cloned().collect();
    paths.sort();
    Ok(Changed { nodes: build(&paths), marks })
}

/// Drop what git lists but can't be opened as a file: deleted files and submodules.
fn existing_files(dir: &Path, paths: Vec<String>) -> Vec<String> {
    paths.into_iter().filter(|p| std::fs::metadata(dir.join(p)).is_ok_and(|m| m.is_file())).collect()
}

/// Every file under `dir`, breadth first so a truncated listing keeps the top
/// levels. Unreadable directories are skipped; symlinks to directories are not followed.
fn walk(dir: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut queue = VecDeque::from([String::new()]);
    while let Some(prefix) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(dir.join(&prefix)) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                if name != ".git" {
                    queue.push_back(path);
                }
            } else if kind.is_file() || std::fs::metadata(entry.path()).is_ok_and(|m| m.is_file()) {
                files.push(path);
                if files.len() > MAX_FILES {
                    return files;
                }
            }
        }
    }
    files
}

#[derive(Default)]
struct Dir {
    dirs: BTreeMap<String, Dir>,
    files: Vec<String>,
}

/// Turn `/`-separated file paths into a tree.
fn build(paths: &[String]) -> Vec<Node> {
    let mut root = Dir::default();
    for path in paths {
        let mut dir = &mut root;
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_some() {
                dir = dir.dirs.entry(part.to_string()).or_default();
            } else {
                dir.files.push(part.to_string());
            }
        }
    }
    nodes(root, "")
}

fn nodes(dir: Dir, prefix: &str) -> Vec<Node> {
    let join = |name: &str| if prefix.is_empty() { name.to_string() } else { format!("{prefix}/{name}") };
    let by_name = |a: &String, b: &String| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b));

    let mut dirs: Vec<(String, Dir)> = dir.dirs.into_iter().collect();
    dirs.sort_by(|a, b| by_name(&a.0, &b.0));
    let mut files = dir.files;
    files.sort_by(by_name);

    let mut out = Vec::with_capacity(dirs.len() + files.len());
    for (name, sub) in dirs {
        let path = join(&name);
        let children = nodes(sub, &path);
        out.push(Node { name, path, children });
    }
    for name in files {
        out.push(Node { path: join(&name), name, children: Vec::new() });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;

    fn paths(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// `name` or `name/` per node, depth first.
    fn outline(nodes: &[Node]) -> Vec<String> {
        let mut out = Vec::new();
        for n in nodes {
            out.push(if !n.children.is_empty() { format!("{}/", n.path) } else { n.path.clone() });
            out.extend(outline(&n.children));
        }
        out
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("codey-dir-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::canonicalize(&p).unwrap()
    }

    fn write(root: &Path, rel: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "x\n").unwrap();
    }

    #[test]
    fn directories_first_then_names_ignoring_case() {
        let tree = build(&paths(&["b.rs", "Zed.md", "a.rs", "src/main.rs", "Docs/x.md", "src/a/deep.rs"]));
        assert_eq!(
            outline(&tree),
            ["Docs/", "Docs/x.md", "src/", "src/a/", "src/a/deep.rs", "src/main.rs", "a.rs", "b.rs", "Zed.md"]
        );
        assert_eq!(tree[1].children[1].name, "main.rs");
    }

    #[test]
    fn file_paths_follow_the_listed_order() {
        let tree = build(&paths(&["b.rs", "src/main.rs", "Docs/x.md", "src/a/deep.rs"]));
        assert_eq!(file_paths(&tree), ["Docs/x.md", "src/a/deep.rs", "src/main.rs", "b.rs"]);
    }

    #[test]
    fn walk_skips_dot_git_and_empty_directories() {
        let root = temp_dir("walk");
        write(&root, "a.txt");
        write(&root, "sub/b.txt");
        write(&root, ".git/config");
        write(&root, ".hidden");
        std::fs::create_dir_all(root.join("empty")).unwrap();

        let mut files = walk(&root);
        files.sort();
        assert_eq!(files, [".hidden", "a.txt", "sub/b.txt"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn changed_outside_a_repository_is_an_error() {
        let root = temp_dir("norepo");
        // A temp dir could sit inside a repository on some machines; only check when it doesn't.
        if git::repo_root(&root).is_err() {
            assert!(changed(&root).is_err());
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_directory_is_an_error() {
        let err = list(Path::new("/no/such/codey/dir")).unwrap_err();
        assert_eq!(err.to_string(), "No such file or directory");
    }

    #[test]
    fn git_listing_leaves_out_ignored_and_deleted_files() {
        let root = temp_dir("git");
        let git = |args: &[&str]| {
            Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .is_ok_and(|o| o.status.success())
        };
        if !git(&["init", "-q"]) {
            return; // git isn't installed
        }
        write(&root, ".gitignore");
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        write(&root, "src/main.rs");
        write(&root, "gone.rs");
        assert!(git(&["add", "."]) && git(&["commit", "-qm", "init"]));
        std::fs::remove_file(root.join("gone.rs")).unwrap();
        write(&root, "target/debug/big.o");
        write(&root, "untracked.rs");

        let listing = list(&root).unwrap();
        assert!(listing.from_git && !listing.truncated);
        assert_eq!(listing.file_count, 3);
        assert_eq!(outline(&listing.nodes), ["src/", "src/main.rs", ".gitignore", "untracked.rs"]);

        // A subdirectory lists only its own files, relative to itself.
        let sub = list(&root.join("src")).unwrap();
        assert_eq!(outline(&sub.nodes), ["main.rs"]);

        // Changed: the untracked file, a modified one, a staged new one and the deleted one.
        std::fs::write(root.join("src/main.rs"), "changed\n").unwrap();
        // Not the deleted file's content, or git calls it a rename.
        std::fs::write(root.join("src/new.rs"), "brand new\n").unwrap();
        assert!(git(&["add", "src/new.rs"]));
        let changed = changed(&root).unwrap();
        assert_eq!(outline(&changed.nodes), ["src/", "src/main.rs", "src/new.rs", "gone.rs", "untracked.rs"]);
        assert_eq!(changed.marks["src/main.rs"], 'M');
        assert_eq!(changed.marks["src/new.rs"], 'A');
        assert_eq!(changed.marks["untracked.rs"], 'U');
        assert_eq!(changed.marks["gone.rs"], 'D');
        assert_eq!(changed.marks.len(), 4);
        // From a subdirectory, paths are relative to it and limited to it.
        let sub = super::changed(&root.join("src")).unwrap();
        assert_eq!(outline(&sub.nodes), ["main.rs", "new.rs"]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
