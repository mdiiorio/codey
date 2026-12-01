//! Reading changes from git. No GPUI dependency.
//!
//! Changes are the working tree (staged and unstaged together) against `HEAD`,
//! like `git diff HEAD`, plus untracked files that aren't ignored.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::file::{self, LoadError};

/// The hash of git's empty tree, used as the base in a repository with no commits.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
}

/// One changed file. Paths are relative to the repository root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub kind: ChangeKind,
    /// The path in the base; `None` for added and untracked files.
    pub old_path: Option<PathBuf>,
    /// The path in the working tree; `None` for deleted files.
    pub new_path: Option<PathBuf>,
}

impl Change {
    /// The path to show: the new one, or the old one for a deleted file.
    pub fn path(&self) -> &Path {
        self.new_path.as_deref().or(self.old_path.as_deref()).expect("a change has a path")
    }
}

/// Both sides of one changed file, decoded for display.
#[derive(Debug)]
pub struct FileDiff {
    pub change: Change,
    /// Absolute path of the shown file in the working tree (it may not exist).
    pub abs_path: PathBuf,
    pub old_text: String,
    pub new_text: String,
    /// Either side was not valid UTF-8.
    pub lossy: bool,
}

#[derive(Debug)]
pub enum GitError {
    /// git couldn't be run at all.
    NotInstalled,
    NotARepo,
    /// A git command failed; carries its stderr.
    Command(String),
    NoChanges,
    /// Every changed file was binary or too large.
    NothingShowable,
}

impl GitError {
    pub fn exit_code(&self) -> i32 {
        match self {
            GitError::NothingShowable => 3,
            _ => 1,
        }
    }
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitError::NotInstalled => f.write_str("git not found"),
            GitError::NotARepo => f.write_str("not a git repository"),
            GitError::Command(msg) => f.write_str(msg),
            GitError::NoChanges => f.write_str("no changes"),
            GitError::NothingShowable => f.write_str("no changed text files (only binary or too large)"),
        }
    }
}

/// Run git in `dir` and return its stdout.
fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, GitError> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=off", "-c", "diff.relative=false"])
        .args(args)
        .output()
        .map_err(|_| GitError::NotInstalled)?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let msg = msg.strip_prefix("fatal: ").unwrap_or(&msg).to_string();
        return Err(GitError::Command(msg));
    }
    Ok(out.stdout)
}

/// The repository root containing `dir`.
pub fn repo_root(dir: &Path) -> Result<PathBuf, GitError> {
    match git(dir, &["rev-parse", "--show-toplevel"]) {
        Ok(out) => Ok(PathBuf::from(String::from_utf8_lossy(&out).trim_end_matches(['\n', '\r']))),
        Err(GitError::Command(msg)) if msg.contains("not a git repository") => Err(GitError::NotARepo),
        Err(e) => Err(e),
    }
}

/// Tracked files plus untracked ones that aren't ignored, under `dir` and
/// relative to it. Includes files deleted from the working tree.
pub fn list_files(dir: &Path) -> Result<Vec<String>, GitError> {
    let out = git(dir, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"])?;
    Ok(split_z(&out).collect())
}

/// `HEAD`, or the empty tree when there are no commits yet.
fn base(root: &Path) -> &'static str {
    match git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]) {
        Ok(_) => "HEAD",
        Err(_) => EMPTY_TREE,
    }
}

/// List the changed files under `pathspec` (relative to `cwd`), sorted by path.
pub fn changed_files(root: &Path, cwd: &Path, pathspec: Option<&Path>) -> Result<Vec<Change>, GitError> {
    let base = base(root);
    // Pathspecs are resolved against the directory git runs in, so run in `cwd`.
    let mut diff_args = vec!["diff", base, "--name-status", "-z", "--find-renames", "--"];
    let mut ls_args = vec!["ls-files", "--others", "--exclude-standard", "--full-name", "-z", "--"];
    let spec;
    if let Some(p) = pathspec {
        spec = p.to_string_lossy().into_owned();
        diff_args.push(&spec);
        ls_args.push(&spec);
    }
    let mut changes = parse_name_status(&git(cwd, &diff_args)?);
    changes.extend(split_z(&git(cwd, &ls_args)?).map(|p| Change {
        kind: ChangeKind::Untracked,
        old_path: None,
        new_path: Some(PathBuf::from(p)),
    }));
    changes.sort_by(|a, b| a.path().cmp(b.path()));
    Ok(changes)
}

fn split_z(out: &[u8]) -> impl Iterator<Item = String> + '_ {
    out.split(|&b| b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned())
}

/// Parse `git diff --name-status -z` output.
fn parse_name_status(out: &[u8]) -> Vec<Change> {
    let mut fields = split_z(out);
    let mut changes = Vec::new();
    while let Some(status) = fields.next() {
        let Some(first) = fields.next() else { break };
        let change = match status.as_bytes()[0] {
            b'A' => Change { kind: ChangeKind::Added, old_path: None, new_path: Some(first.into()) },
            b'D' => Change { kind: ChangeKind::Deleted, old_path: Some(first.into()), new_path: None },
            b'R' | b'C' => {
                let Some(second) = fields.next() else { break };
                let kind = if status.starts_with('R') { ChangeKind::Renamed } else { ChangeKind::Added };
                let old = (kind == ChangeKind::Renamed).then(|| first.into());
                Change { kind, old_path: old, new_path: Some(second.into()) }
            }
            // M, T (type change), U (unmerged) and anything else.
            _ => Change { kind: ChangeKind::Modified, old_path: Some(first.clone().into()), new_path: Some(first.into()) },
        };
        changes.push(change);
    }
    changes
}

/// The `HEAD` version of the working-tree file at `path`, decoded for
/// display, to mark the file's changes against. Empty for a file that git
/// would list but `HEAD` doesn't have (new, untracked, or no commits yet), as
/// in Diff mode. `None` when there is nothing to compare: not in a repository,
/// ignored, git missing or failing, or a base that can't be shown (binary,
/// too large).
pub fn head_text(path: &Path) -> Option<String> {
    let dir = path.parent()?;
    let name = path.file_name()?.to_str()?;
    // `--full-name` gives the path from the repository root, which `HEAD:` needs.
    let listed = git(dir, &["ls-files", "--cached", "--others", "--exclude-standard", "--full-name", "-z", "--", name]).ok()?;
    let full = split_z(&listed).next()?;
    let blob = match git(dir, &["cat-file", "blob", &format!("HEAD:{full}")]) {
        Ok(blob) => blob,
        Err(GitError::Command(_)) => return Some(String::new()),
        Err(_) => return None,
    };
    if blob.len() as u64 > file::MAX_BYTES {
        return None;
    }
    file::decode(blob).ok().map(|(text, _)| text)
}

/// Why one changed file can't be shown.
#[derive(Debug)]
pub enum SkipReason {
    /// Binary, too large, a directory (submodule) or unreadable: skip it.
    Unshowable,
    Git(GitError),
}

impl From<LoadError> for SkipReason {
    fn from(_: LoadError) -> Self {
        SkipReason::Unshowable
    }
}

/// Load both sides of `change`.
pub fn load(root: &Path, change: &Change) -> Result<FileDiff, SkipReason> {
    let old = match &change.old_path {
        None => Vec::new(),
        Some(p) => {
            let spec = format!("{}:{}", base(root), p.to_string_lossy());
            git(root, &["cat-file", "blob", &spec]).map_err(SkipReason::Git)?
        }
    };
    let new = match &change.new_path {
        None => Vec::new(),
        Some(p) => read_worktree(&root.join(p))?,
    };
    if old.len() as u64 > file::MAX_BYTES {
        return Err(SkipReason::Unshowable);
    }
    let (old_text, old_lossy) = file::decode(old)?;
    let (new_text, new_lossy) = file::decode(new)?;
    Ok(FileDiff {
        change: change.clone(),
        abs_path: root.join(change.path()),
        old_text,
        new_text,
        lossy: old_lossy || new_lossy,
    })
}

fn read_worktree(path: &Path) -> Result<Vec<u8>, LoadError> {
    let meta = std::fs::symlink_metadata(path).map_err(LoadError::File)?;
    if meta.is_symlink() {
        // git stores a symlink as its target path; show that.
        let target = std::fs::read_link(path).map_err(LoadError::File)?;
        return Ok(target.to_string_lossy().into_owned().into_bytes());
    }
    if meta.is_dir() {
        return Err(LoadError::IsDirectory); // a submodule
    }
    if meta.len() > file::MAX_BYTES {
        return Err(LoadError::TooLarge);
    }
    std::fs::read(path).map_err(LoadError::File)
}

/// The first changed file that can be shown and its 0-based index.
pub fn first_showable(root: &Path, changes: &[Change]) -> Result<(FileDiff, usize), GitError> {
    if changes.is_empty() {
        return Err(GitError::NoChanges);
    }
    find_showable(root, changes, 0, true)?.ok_or(GitError::NothingShowable)
}

/// Starting at index `start` and moving forward or back, the first changed
/// file that can be shown and its 0-based index; `None` if there's none.
/// Files that can't be shown (binary, too large, …) are passed over.
pub fn find_showable(
    root: &Path,
    changes: &[Change],
    start: usize,
    forward: bool,
) -> Result<Option<(FileDiff, usize)>, GitError> {
    let indices: Box<dyn Iterator<Item = usize>> = if forward {
        Box::new(start..changes.len())
    } else {
        Box::new((0..=start.min(changes.len().saturating_sub(1))).rev())
    };
    for i in indices {
        match load(root, &changes[i]) {
            Ok(diff) => return Ok(Some((diff, i))),
            Err(SkipReason::Git(e)) => return Err(e),
            Err(SkipReason::Unshowable) => continue,
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_status_parsing() {
        let out = b"M\0src/a.rs\0A\0new.rs\0D\0gone.rs\0R087\0old name.rs\0renamed.rs\0";
        let c = parse_name_status(out);
        assert_eq!(c.len(), 4);
        assert_eq!(c[0].kind, ChangeKind::Modified);
        assert_eq!(c[0].path(), Path::new("src/a.rs"));
        assert_eq!(c[1].kind, ChangeKind::Added);
        assert!(c[1].old_path.is_none());
        assert_eq!(c[2].kind, ChangeKind::Deleted);
        assert_eq!(c[2].path(), Path::new("gone.rs"));
        assert_eq!(c[3].kind, ChangeKind::Renamed);
        assert_eq!(c[3].old_path.as_deref(), Some(Path::new("old name.rs")));
        assert_eq!(c[3].path(), Path::new("renamed.rs"));
    }

    /// A throwaway repository; skipped when git isn't installed.
    struct Repo(PathBuf);
    impl Repo {
        fn new(tag: &str) -> Option<Self> {
            let p = std::env::temp_dir().join(format!("codey-git-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            let p = std::fs::canonicalize(&p).unwrap();
            let repo = Repo(p);
            repo.run(&["init", "-q"])?;
            Some(repo)
        }
        fn run(&self, args: &[&str]) -> Option<()> {
            let ok = Command::new("git")
                .arg("-C")
                .arg(&self.0)
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .ok()?
                .status
                .success();
            ok.then_some(())
        }
        fn write(&self, name: &str, bytes: &[u8]) {
            std::fs::write(self.0.join(name), bytes).unwrap();
        }
        fn commit(&self) {
            self.run(&["add", "-A"]).unwrap();
            self.run(&["commit", "-q", "-m", "x"]).unwrap();
        }
    }
    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn repo_changes_end_to_end() {
        let Some(repo) = Repo::new("e2e") else { return };
        let root = &repo.0;
        assert_eq!(&repo_root(root).unwrap(), root);
        repo.write("b.rs", b"fn b() {}\n");
        repo.write("c.rs", b"fn c() {}\n");
        repo.write("img.bin", b"x\0y");
        repo.commit();
        assert!(matches!(first_showable(root, &changed_files(root, root, None).unwrap()), Err(GitError::NoChanges)));

        repo.write("img.bin", b"z\0y");
        repo.write("c.rs", b"fn c() { 1 }\n");
        repo.write("a.txt", b"untracked\n");
        std::fs::remove_file(root.join("b.rs")).unwrap();

        let changes = changed_files(root, root, None).unwrap();
        let paths: Vec<_> = changes.iter().map(|c| c.path().to_path_buf()).collect();
        assert_eq!(paths, ["a.txt", "b.rs", "c.rs", "img.bin"].map(PathBuf::from));
        assert_eq!(changes[0].kind, ChangeKind::Untracked);
        assert_eq!(changes[1].kind, ChangeKind::Deleted);

        let (diff, index) = first_showable(root, &changes).unwrap();
        assert_eq!(index, 0);
        assert_eq!(diff.old_text, "");
        assert_eq!(diff.new_text, "untracked\n");

        let deleted = load(root, &changes[1]).unwrap();
        assert_eq!(deleted.old_text, "fn b() {}\n");
        assert_eq!(deleted.new_text, "");

        // Stepping skips the binary file in either direction.
        assert!(find_showable(root, &changes, 3, true).unwrap().is_none());
        assert_eq!(find_showable(root, &changes, 3, false).unwrap().unwrap().1, 2);
        assert_eq!(find_showable(root, &changes, 1, true).unwrap().unwrap().1, 1);
        assert!(find_showable(root, &changes, 4, true).unwrap().is_none());

        // A pathspec narrows the list; the binary file alone can't be shown.
        let only_bin = changed_files(root, root, Some(Path::new("img.bin"))).unwrap();
        assert!(matches!(first_showable(root, &only_bin), Err(GitError::NothingShowable)));
    }

    #[test]
    fn head_text_of_one_file() {
        let Some(repo) = Repo::new("head") else { return };
        let root = &repo.0;
        std::fs::create_dir_all(root.join("sub")).unwrap();
        repo.write("sub/a.rs", b"one\r\ntwo\n");
        repo.write(".gitignore", b"*.log\n");
        repo.commit();
        repo.write("sub/a.rs", b"one\nTWO\n");
        repo.write("new.rs", b"new\n");
        repo.write("out.log", b"ignored\n");
        // Decoded like the working-tree file: CRLF becomes LF.
        assert_eq!(head_text(&root.join("sub/a.rs")).as_deref(), Some("one\ntwo\n"));
        // Untracked: nothing in HEAD, so everything counts as added.
        assert_eq!(head_text(&root.join("new.rs")).as_deref(), Some(""));
        // Ignored: no marks at all.
        assert_eq!(head_text(&root.join("out.log")), None);
    }

    #[test]
    fn repo_without_commits() {
        let Some(repo) = Repo::new("fresh") else { return };
        repo.write("x.rs", b"fn x() {}\n");
        repo.run(&["add", "x.rs"]).unwrap();
        let changes = changed_files(&repo.0, &repo.0, None).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, ChangeKind::Added);
        let (diff, _) = first_showable(&repo.0, &changes).unwrap();
        assert_eq!(diff.new_text, "fn x() {}\n");
    }

    #[test]
    fn not_a_repo() {
        let p = std::env::temp_dir().join(format!("codey-norepo-{}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        // The temp dir could itself be inside a repo on odd setups; only check the error path.
        if let Err(e) = repo_root(&p) {
            assert_eq!(e.exit_code(), 1);
        }
        let _ = std::fs::remove_dir_all(&p);
    }
}
