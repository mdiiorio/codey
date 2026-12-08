//! Reading changes from git. No GPUI dependency.
//!
//! Changes are the working tree (staged and unstaged together) against `HEAD`,
//! like `git diff HEAD`, plus untracked files that aren't ignored.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::io::Read as _;
use std::process::{Command, Stdio};
use std::sync::{OnceLock, mpsc};
use std::time::Duration;

use crate::file;

/// Longest a git command may run. Normal calls take milliseconds and a cold
/// `ls-files --others` on a large repository a second or two; this only
/// catches a hang (an LFS filter, a dead network mount).
const GIT_TIMEOUT: Duration = Duration::from_secs(10);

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

impl std::error::Error for GitError {}

/// Where Homebrew puts its tools (Apple silicon, then Intel), such as
/// `git-lfs`, which git runs as a filter in an LFS repository.
const TOOL_DIRS: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];

/// `path` with each of `dirs` it lacks added at the end, so its own order
/// still wins.
fn path_with(path: Option<&OsStr>, dirs: &[&str]) -> OsString {
    let mut entries: Vec<PathBuf> = path.map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
    for dir in dirs {
        if !entries.iter().any(|e| e == Path::new(dir)) {
            entries.push(PathBuf::from(dir));
        }
    }
    std::env::join_paths(entries).unwrap_or_else(|_| path.map(OsStr::to_os_string).unwrap_or_default())
}

/// The PATH git runs with. An app started from the Dock or Finder gets only
/// macOS's default PATH, without Homebrew, so git couldn't find `git-lfs`.
fn git_path() -> &'static OsStr {
    static PATH: OnceLock<OsString> = OnceLock::new();
    PATH.get_or_init(|| path_with(std::env::var_os("PATH").as_deref(), &TOOL_DIRS))
}

/// Run git in `dir` and return its stdout. A command that runs longer than
/// `GIT_TIMEOUT` is killed and reported as failed.
fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, GitError> {
    git_with_timeout(dir, args, GIT_TIMEOUT)
}

fn git_with_timeout(dir: &Path, args: &[&str], timeout: Duration) -> Result<Vec<u8>, GitError> {
    let mut child = Command::new("git")
        .env("PATH", git_path())
        // Never take `index.lock` (to refresh the index) under the user's own git commands.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=off", "-c", "diff.relative=false"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| GitError::NotInstalled)?;
    // Read both pipes on their own threads, so a full one never stalls git,
    // and wait for stdout to close (git exiting) no longer than `timeout`.
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        unreachable!("both pipes were asked for")
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = tx.send(stdout.read_to_end(&mut out).map(|_| out));
    });
    let errors = std::thread::spawn(move || {
        let mut err = Vec::new();
        let _ = stderr.read_to_end(&mut err);
        err
    });
    let Ok(read) = rx.recv_timeout(timeout) else {
        let _ = child.kill();
        let _ = child.wait();
        let what = args.first().copied().unwrap_or_default();
        return Err(GitError::Command(format!("git {what} took longer than {} s", timeout.as_secs_f64())));
    };
    let status = child.wait().map_err(|e| GitError::Command(e.to_string()))?;
    let out = read.map_err(|e| GitError::Command(e.to_string()))?;
    if !status.success() {
        let err = errors.join().unwrap_or_default();
        let msg = String::from_utf8_lossy(&err).trim().to_string();
        let msg = msg.strip_prefix("fatal: ").unwrap_or(&msg).to_string();
        return Err(GitError::Command(msg));
    }
    Ok(out)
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

/// The repository's git directory, absolute and without symlinks. For a
/// worktree this is its own directory under the main repository's `.git`,
/// which holds its `index` and `HEAD`.
pub fn git_dir(dir: &Path) -> Result<PathBuf, GitError> {
    let out = git(dir, &["rev-parse", "--absolute-git-dir"])?;
    let path = PathBuf::from(String::from_utf8_lossy(&out).trim_end_matches(['\n', '\r']));
    Ok(std::fs::canonicalize(&path).unwrap_or(path))
}

/// What the working tree has checked out, for the status bar: `main`, a
/// linked worktree's name with its branch (`worktree wt2 · fix-scroll`, or
/// `worktree fix-scroll` when they match), `detached 1a2b3c4`, with
/// ` (rebasing)` or ` (merging)` in the middle of one. Read from the files in
/// `git_dir` (as `git_dir` returns it) without running git, so it costs a few
/// small file reads; `None` if `HEAD` can't be read.
pub fn head_label(git_dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let read = |name: &str| std::fs::read_to_string(git_dir.join(name)).ok();
    // A rebase detaches `HEAD`; the branch being rebased is kept aside.
    let rebasing = read("rebase-merge/head-name").or_else(|| read("rebase-apply/head-name"));
    let mut label = match rebasing.as_deref().and_then(branch_name).or_else(|| branch_name(&head)) {
        Some(branch) => branch.to_string(),
        None => format!("detached {}", head.trim().get(..7)?),
    };
    // A linked worktree's git directory is `.git/worktrees/<name>`, with a
    // `commondir` file pointing back at the main one.
    if git_dir.join("commondir").is_file()
        && let Some(name) = git_dir.file_name().and_then(|n| n.to_str())
    {
        label = if name == label { format!("worktree {name}") } else { format!("worktree {name} \u{b7} {label}") };
    }
    if rebasing.is_some() || git_dir.join("rebase-apply").is_dir() {
        label.push_str(" (rebasing)");
    } else if git_dir.join("MERGE_HEAD").is_file() {
        label.push_str(" (merging)");
    }
    Some(label)
}

/// The branch a symbolic ref names: `ref: refs/heads/main` (or a bare
/// `refs/heads/main`) is `main`; another ref is shown whole.
fn branch_name(head: &str) -> Option<&str> {
    let target = head.trim();
    let target = target.strip_prefix("ref:").map(str::trim).unwrap_or(target);
    if !target.starts_with("refs/") {
        return None;
    }
    Some(target.strip_prefix("refs/heads/").unwrap_or(target))
}

/// The ignored directories under `dir`, relative to it, each ending in `/`
/// (`target/`). git stops at an ignored directory, so this stays quick
/// however much is inside one. Ignored files outside them aren't listed.
pub fn ignored_dirs(dir: &Path) -> Result<Vec<String>, GitError> {
    let out = git(dir, &["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory", "--no-empty-directory"])?;
    Ok(split_z(&out).filter(|p| p.ends_with('/')).collect())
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

/// The `HEAD` version of a file that is gone from the working tree, decoded
/// like a file on disk: the text and whether decoding was lossy. `None` if
/// `HEAD` doesn't have it, or it can't be shown (binary, too large). Works
/// when its directory is gone too.
pub fn deleted_text(path: &Path) -> Option<(String, bool)> {
    // Ask from the nearest directory that still exists; `HEAD:./` is
    // relative to it.
    let dir = path.ancestors().skip(1).find(|dir| dir.is_dir())?;
    let rel: Vec<_> = path.strip_prefix(dir).ok()?.components().map(|c| c.as_os_str().to_str()).collect::<Option<_>>()?;
    let blob = git(dir, &["cat-file", "blob", &format!("HEAD:./{}", rel.join("/"))]).ok()?;
    if blob.len() as u64 > file::MAX_BYTES {
        return None;
    }
    file::decode(blob).ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn path_gains_missing_tool_dirs_at_the_end() {
        let dirs = ["/opt/homebrew/bin", "/usr/local/bin"];
        let path = |s: &str| super::path_with(Some(std::ffi::OsStr::new(s)), &dirs);
        assert_eq!(path("/usr/bin:/bin"), "/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin");
        // Already there: kept where it was, not added twice.
        assert_eq!(path("/opt/homebrew/bin:/usr/bin"), "/opt/homebrew/bin:/usr/bin:/usr/local/bin");
        assert_eq!(super::path_with(None, &dirs), "/opt/homebrew/bin:/usr/local/bin");
    }

    use super::*;

    #[test]
    fn a_hung_git_is_killed() {
        let started = std::time::Instant::now();
        let hang = ["-c", "alias.hang=!sleep 5", "hang"];
        match git_with_timeout(Path::new("."), &hang, Duration::from_millis(200)) {
            Err(GitError::Command(msg)) => assert!(msg.contains("took longer than 0.2 s"), "{msg}"),
            Err(GitError::NotInstalled) => return,
            other => panic!("{other:?}"),
        }
        assert!(started.elapsed() < Duration::from_secs(2), "waited {:?}", started.elapsed());
    }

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
        assert!(changed_files(root, root, None).unwrap().is_empty());

        repo.write("img.bin", b"z\0y");
        repo.write("c.rs", b"fn c() { 1 }\n");
        repo.write("a.txt", b"untracked\n");
        std::fs::remove_file(root.join("b.rs")).unwrap();

        let changes = changed_files(root, root, None).unwrap();
        let paths: Vec<_> = changes.iter().map(|c| c.path().to_path_buf()).collect();
        assert_eq!(paths, ["a.txt", "b.rs", "c.rs", "img.bin"].map(PathBuf::from));
        assert_eq!(changes[0].kind, ChangeKind::Untracked);
        assert_eq!(changes[1].kind, ChangeKind::Deleted);

        // A pathspec narrows the list.
        let only_bin = changed_files(root, root, Some(Path::new("img.bin"))).unwrap();
        assert_eq!(only_bin.len(), 1);
    }

    #[test]
    fn git_dir_and_ignored_dirs() {
        let Some(repo) = Repo::new("watch") else { return };
        let root = &repo.0;
        assert_eq!(git_dir(root).unwrap(), root.join(".git"));
        repo.write(".gitignore", b"target/\n*.log\n");
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        repo.write("target/debug/out", b"x");
        repo.write("a.log", b"x");
        std::fs::create_dir_all(root.join("src")).unwrap();
        repo.write("src/a.rs", b"x");
        // Only directories: `a.log` is ignored but isn't one.
        assert_eq!(ignored_dirs(root).unwrap(), ["target/"]);
        // Relative to a subdirectory.
        assert!(ignored_dirs(&root.join("src")).unwrap().is_empty());
    }

    #[test]
    fn branch_names() {
        assert_eq!(branch_name("ref: refs/heads/main\n"), Some("main"));
        assert_eq!(branch_name("ref: refs/heads/feature/x\n"), Some("feature/x"));
        assert_eq!(branch_name("refs/heads/topic\n"), Some("topic"));
        assert_eq!(branch_name("ref: refs/remotes/origin/main\n"), Some("refs/remotes/origin/main"));
        assert_eq!(branch_name("1a2b3c4d5e6f7a8b9c0d1a2b3c4d5e6f7a8b9c0d\n"), None);
    }

    #[test]
    fn head_labels() {
        let Some(repo) = Repo::new("label") else { return };
        let root = &repo.0;
        repo.run(&["symbolic-ref", "HEAD", "refs/heads/trunk"]).unwrap();
        let git = git_dir(root).unwrap();
        // No commits yet: the branch to be.
        assert_eq!(head_label(&git).as_deref(), Some("trunk"));
        repo.write("a.rs", b"x");
        repo.commit();
        assert_eq!(head_label(&git).as_deref(), Some("trunk"));

        repo.run(&["checkout", "-q", "--detach"]).unwrap();
        let label = head_label(&git).unwrap();
        assert!(label.starts_with("detached ") && label.len() == "detached ".len() + 7, "{label}");
        repo.run(&["checkout", "-q", "trunk"]).unwrap();

        // Linked worktrees, named after their directory.
        let wt = root.join("wt-same");
        repo.run(&["worktree", "add", "-q", "-b", "wt-same", wt.to_str().unwrap()]).unwrap();
        assert_eq!(head_label(&git_dir(&wt).unwrap()).as_deref(), Some("worktree wt-same"));
        let wt = root.join("wt2");
        repo.run(&["worktree", "add", "-q", "-b", "fix", wt.to_str().unwrap()]).unwrap();
        assert_eq!(head_label(&git_dir(&wt).unwrap()).as_deref(), Some("worktree wt2 \u{b7} fix"));

        // In the middle of a rebase, the branch being rebased.
        std::fs::create_dir_all(git.join("rebase-merge")).unwrap();
        std::fs::write(git.join("rebase-merge/head-name"), "refs/heads/trunk\n").unwrap();
        repo.run(&["checkout", "-q", "--detach"]).unwrap();
        assert_eq!(head_label(&git).as_deref(), Some("trunk (rebasing)"));
        std::fs::remove_dir_all(git.join("rebase-merge")).unwrap();

        assert_eq!(head_label(&root.join("nowhere")), None);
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
    fn deleted_text_reads_head() {
        let Some(repo) = Repo::new("deleted") else { return };
        let root = &repo.0;
        std::fs::create_dir_all(root.join("gone/deeper")).unwrap();
        repo.write("a.rs", b"one\r\ntwo\n");
        repo.write("gone/deeper/b.rs", b"bee\n");
        repo.commit();
        std::fs::remove_file(root.join("a.rs")).unwrap();
        std::fs::remove_dir_all(root.join("gone")).unwrap();
        assert_eq!(deleted_text(&root.join("a.rs")), Some(("one\ntwo\n".to_string(), false)));
        // Its whole directory is gone.
        assert_eq!(deleted_text(&root.join("gone/deeper/b.rs")), Some(("bee\n".to_string(), false)));
        // Staged with `git rm`: HEAD still has it.
        repo.run(&["rm", "-q", "--cached", "a.rs"]).unwrap();
        assert!(deleted_text(&root.join("a.rs")).is_some());
        // Never committed.
        assert_eq!(deleted_text(&root.join("never.rs")), None);
    }

    #[test]
    fn repo_without_commits() {
        let Some(repo) = Repo::new("fresh") else { return };
        repo.write("x.rs", b"fn x() {}\n");
        repo.run(&["add", "x.rs"]).unwrap();
        let changes = changed_files(&repo.0, &repo.0, None).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, ChangeKind::Added);
        // No commits: everything counts as added.
        assert_eq!(head_text(&repo.0.join("x.rs")).as_deref(), Some(""));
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
