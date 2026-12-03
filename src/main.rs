mod diff;
mod dir;
mod file;
mod fuzzy;
mod git;
mod language;
mod quick_open;
mod state;
mod vi;
mod viewer;
mod watch;
#[cfg(feature = "walkthrough")]
mod walkthrough;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;

use crate::file::LoadedFile;

/// A minimal native read-only source viewer.
#[derive(Parser, Debug)]
#[command(name = "codey", version, about)]
struct Args {
    /// File to show, or a directory to browse. A file opens in the tree of
    /// its git repository (or its directory). `path:N` jumps to line N.
    /// With `--diff`, optional (default: the current directory).
    #[arg(value_name = "FILE", required_unless_present = "diff")]
    file: Option<PathBuf>,

    /// Open with the diff against `HEAD` shown (⌘D toggles it): for a
    /// directory, at its first changed file.
    #[arg(long, conflicts_with = "line")]
    diff: bool,

    /// Override language detection (e.g. rust, python, plain).
    #[arg(long, value_name = "LANG", value_parser = parse_lang_arg)]
    lang: Option<LangArg>,

    /// Scroll to line N (1-based). Also accepted as `+N`.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    line: Option<u32>,

    /// Run a walkthrough script against the window, then exit.
    #[cfg(feature = "walkthrough")]
    #[arg(long, value_name = "SCRIPT")]
    script: Option<PathBuf>,

    /// Where the walkthrough writes screenshots and result.txt.
    #[cfg(feature = "walkthrough")]
    #[arg(long, value_name = "DIR", default_value = "walkthrough-out")]
    script_out: PathBuf,
}

/// A validated `--lang` value; `LangArg(None)` is `plain`.
/// (A newtype, because clap treats `Option<Option<T>>` as an optional value.)
#[derive(Clone, Copy, Debug, PartialEq)]
struct LangArg(Option<&'static str>);

fn parse_lang_arg(s: &str) -> Result<LangArg, String> {
    language::parse_lang(s).map(LangArg)
}

/// What to open, after applying the `path:N` rule.
#[derive(Debug, PartialEq)]
struct Target {
    path: PathBuf,
    line: Option<u32>,
}

fn main() -> ExitCode {
    let args = Args::parse_from(rewrite_plus_line(std::env::args_os()));
    // Loaded first so a bad script is reported before any other work.
    let script = match load_script(&args) {
        Ok(script) => script,
        Err(code) => return code,
    };
    if args.diff {
        return run_diff(&args, script);
    }
    let file = args.file.as_deref().expect("clap requires FILE without --diff");

    let Target { path, line: path_line } = resolve_target(file, |p| p.exists());
    if path.is_dir() {
        if args.line.is_some() {
            eprintln!("codey: --line needs a file, not a directory");
            return ExitCode::from(2);
        }
        return run_dir(&path, &args, script, None);
    }
    // Messages show the path as typed (minus any `:N` suffix).
    let loaded = match file::load_path(&path, &path.to_string_lossy()) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("codey: {}: {err}", path.display());
            return ExitCode::from(err.exit_code() as u8);
        }
    };
    let canonical = loaded.path.clone();
    let config = viewer_config(loaded, args.lang.map(|l| l.0), args.line.or(path_line));
    run_file(&canonical, config, false, &args, script)
}

/// `codey FILE`: directory mode at the file's git repository (or, outside
/// one, its directory), with the file open and selected in the tree.
/// `path` is the file's canonical path.
fn run_file(path: &Path, file: viewer::ViewerConfig, diff: bool, args: &Args, script: viewer::Script) -> ExitCode {
    let (root, rel) = file_root(path);
    run_dir(&root, args, script, Some(viewer::Start { path: rel, file, diff }))
}

/// The directory to list for the file at `path` (canonical), and the file's
/// path relative to it with `/` separators.
fn file_root(path: &Path) -> (PathBuf, String) {
    let parent = path.parent().unwrap_or(Path::new("/"));
    let root = git::repo_root(parent).ok().filter(|root| path.starts_with(root)).unwrap_or_else(|| parent.to_path_buf());
    let rel = path.strip_prefix(&root).unwrap_or(path);
    let rel: Vec<_> = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect();
    (root, rel.join("/"))
}

/// The window frames and tree width saved by earlier runs, read before GPUI
/// starts (one small file). A scripted run keeps nothing unless
/// `CODEY_STATE_DIR` points it somewhere, so its screenshots don't depend on
/// earlier runs.
fn memory(script: &viewer::Script) -> viewer::Memory {
    let keep = script.is_none() || std::env::var_os(state::DIR_VAR).is_some();
    let path = if keep { state::path() } else { None };
    let saved = path.as_deref().map(state::load).unwrap_or_default();
    viewer::Memory { path, saved }
}

/// Everything the window shows for one loaded file.
fn viewer_config(loaded: LoadedFile, lang: Option<Option<&'static str>>, initial_line: Option<u32>) -> viewer::ViewerConfig {
    let detected = language::detect(Some(&loaded.path), loaded.first_line(), lang);
    let line_count = loaded.line_count();
    let too_large = language::too_large_to_highlight(loaded.text.len(), line_count);
    let base = git::head_text(&loaded.path);
    let marks = base.as_deref().map(|base| diff::gutter_marks(base, &loaded.text));
    viewer::ViewerConfig {
        title: window_title(&loaded, too_large, false),
        diff_title: window_title(&loaded, too_large, true),
        base,
        language: if too_large { None } else { detected },
        language_display: language::display_name(detected),
        line_count,
        lossy: loaded.lossy,
        highlighting_off: too_large && detected.is_some(),
        initial_line,
        marks,
        text: loaded.text,
    }
}

/// `codey <DIR>`: list the directory here, before GPUI starts. Files load
/// later from the window, where an error is shown in place of the file.
/// `start` is a file, already loaded, to open at launch.
fn run_dir(path: &Path, args: &Args, script: viewer::Script, start: Option<viewer::Start>) -> ExitCode {
    let listing = match dir::list(path) {
        Ok(listing) => listing,
        Err(err) => {
            eprintln!("codey: {}: {err}", path.display());
            return ExitCode::from(1);
        }
    };
    let root = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let title = dir_title(&root);
    let status = dir_status(&listing);
    let lang = args.lang.map(|l| l.0);
    // Read again each time the changed-files tab is shown.
    // `R` in the tree lists the directory again.
    let watch_root = root.clone();
    let reload_root = root.clone();
    let reload = move || match dir::list(&reload_root) {
        Ok(listing) => {
            let status = dir_status(&listing);
            Ok(viewer::Relisting { status, truncated: listing.truncated, nodes: listing.nodes })
        }
        Err(err) => Err(err.to_string()),
    };
    let changed_root = root.clone();
    let changed = move || dir::changed(&changed_root).map_err(|e| e.to_string());
    let load = move |rel: &str| -> Result<viewer::ViewerConfig, String> {
        let loaded = file::load_path(&root.join(rel), rel).map_err(|e| e.to_string())?;
        Ok(viewer_config(loaded, lang, None))
    };
    let config = viewer::DirConfig {
        title,
        status,
        root: watch_root,
        truncated: listing.truncated,
        nodes: listing.nodes,
        load: std::sync::Arc::new(load),
        reload: std::sync::Arc::new(reload),
        changed: std::sync::Arc::new(changed),
        start,
    };
    let memory = memory(&script);
    viewer::run_dir(config, memory, script);
    ExitCode::SUCCESS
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

/// Read the `--script` file, if one was given.
#[cfg(feature = "walkthrough")]
fn load_script(args: &Args) -> Result<viewer::Script, ExitCode> {
    let Some(path) = &args.script else { return Ok(None) };
    walkthrough::Script::load(path, args.script_out.clone()).map(Some).map_err(|err| {
        eprintln!("codey: {}: {err}", path.display());
        ExitCode::from(2)
    })
}

#[cfg(not(feature = "walkthrough"))]
fn load_script(_: &Args) -> Result<viewer::Script, ExitCode> {
    Ok(None)
}

/// `codey --diff [PATH]`: a directory (default `.`) opens with its first
/// changed file shown as a diff; a file opens with its diff shown.
/// Everything that can fail happens here, before GPUI starts.
fn run_diff(args: &Args, script: viewer::Script) -> ExitCode {
    let fail = |err: git::GitError| {
        eprintln!("codey: {err}");
        ExitCode::from(err.exit_code() as u8)
    };
    let path = args.file.clone().unwrap_or_else(|| PathBuf::from("."));
    let lang = args.lang.map(|l| l.0);
    if path.is_dir() {
        let changed = match dir::changed(&path) {
            Ok(c) => c,
            Err(e) => return fail(e),
        };
        let files = dir::file_paths(&changed.nodes);
        if files.is_empty() {
            return fail(git::GitError::NoChanges);
        }
        // The first file, in the tree's order, that can be shown and still
        // differs from `HEAD`.
        let start = files.into_iter().find_map(|rel| {
            let loaded = file::load_path(&path.join(&rel), &rel).ok()?;
            let config = viewer_config(loaded, lang, None);
            let changed = config.marks.as_ref().is_some_and(|m| !m.is_empty());
            changed.then_some(viewer::Start { path: rel, file: config, diff: true })
        });
        return match start {
            Some(start) => run_dir(&path, args, script, Some(start)),
            None => fail(git::GitError::NothingShowable),
        };
    }
    let loaded = match file::load_path(&path, &path.to_string_lossy()) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("codey: {}: {err}", path.display());
            return ExitCode::from(err.exit_code() as u8);
        }
    };
    let canonical = loaded.path.clone();
    let config = viewer_config(loaded, lang, None);
    match &config.marks {
        None => {
            // Say why: outside a repository, git missing, or an ignored file.
            let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            return fail(git::repo_root(dir).err().unwrap_or(git::GitError::NoChanges));
        }
        Some(marks) if marks.is_empty() => return fail(git::GitError::NoChanges),
        Some(_) => {}
    }
    run_file(&canonical, config, true, args, script)
}

/// Turn `+N` into `--line=N` so clap can parse it.
fn rewrite_plus_line(args: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    args.into_iter()
        .enumerate()
        .map(|(i, a)| match a.to_str() {
            Some(s) if i > 0 && s.len() > 1 && s.starts_with('+') && s[1..].bytes().all(|b| b.is_ascii_digit()) => {
                OsString::from(format!("--line={}", &s[1..]))
            }
            _ => a,
        })
        .collect()
}

/// Apply the `path:N` rule: it only applies when the whole argument doesn't
/// exist but the part before the colon does.
fn resolve_target(arg: &Path, exists: impl Fn(&Path) -> bool) -> Target {
    if !exists(arg) {
        if let Some(s) = arg.to_str() {
            if let Some((head, tail)) = s.rsplit_once(':') {
                if !head.is_empty() && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
                    if let Ok(n) = tail.parse::<u32>() {
                        if n > 0 && exists(Path::new(head)) {
                            return Target { path: PathBuf::from(head), line: Some(n) };
                        }
                    }
                }
            }
        }
    }
    Target { path: arg.to_path_buf(), line: None }
}

/// `main.rs — ~/src/codey/src`, plus `— diff` with `diff`, plus notes.
fn window_title(f: &LoadedFile, too_large: bool, diff: bool) -> String {
    let name = f.path.file_name().map_or_else(|| f.name.clone(), |n| n.to_string_lossy().into_owned());
    let mut title = match f.path.parent() {
        Some(parent) => format!("{name} — {}", tildify(parent)),
        None => name,
    };
    if diff {
        title.push_str(" — diff");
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
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        if let Ok(rest) = path.strip_prefix(&home) {
            return if rest.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~/{}", rest.display())
            };
        }
    }
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    fn parse(v: &[&str]) -> Result<Args, clap::Error> {
        Args::try_parse_from(rewrite_plus_line(os(v)))
    }

    #[test]
    fn path_line_when_only_prefix_exists() {
        let exists = |p: &Path| p == Path::new("src/main.rs");
        assert_eq!(
            resolve_target(Path::new("src/main.rs:40"), exists),
            Target { path: "src/main.rs".into(), line: Some(40) }
        );
    }

    #[test]
    fn path_line_not_applied_when_prefix_missing() {
        assert_eq!(
            resolve_target(Path::new("nope.rs:40"), |_| false),
            Target { path: "nope.rs:40".into(), line: None }
        );
    }

    #[test]
    fn real_filename_with_colon_wins() {
        let exists = |p: &Path| p == Path::new("weird:12") || p == Path::new("weird");
        assert_eq!(
            resolve_target(Path::new("weird:12"), exists),
            Target { path: "weird:12".into(), line: None }
        );
    }

    #[test]
    fn non_numeric_suffix_is_a_path() {
        let exists = |p: &Path| p == Path::new("C");
        assert_eq!(
            resolve_target(Path::new("C:foo"), exists),
            Target { path: "C:foo".into(), line: None }
        );
    }

    #[test]
    fn plus_n_and_line_flag() {
        let a = parse(&["codey", "+42", "x.rs"]).unwrap();
        assert_eq!(a.line, Some(42));
        let a = parse(&["codey", "--line", "7", "x.rs"]).unwrap();
        assert_eq!(a.line, Some(7));
        assert!(parse(&["codey", "--line", "0", "x.rs"]).is_err());
    }

    #[test]
    fn line_flag_overrides_path_suffix() {
        // main() uses `args.line.or(path_line)`; check the precedence directly.
        let a = parse(&["codey", "--line", "5", "src/main.rs:40"]).unwrap();
        let exists = |p: &Path| p == Path::new("src/main.rs");
        let Target { line: path_line, .. } = resolve_target(a.file.as_deref().unwrap(), exists);
        assert_eq!(a.line.or(path_line), Some(5));
    }

    #[test]
    fn lang_flag() {
        assert_eq!(parse(&["codey", "--lang", "rust", "x"]).unwrap().lang, Some(LangArg(Some("rust"))));
        assert_eq!(parse(&["codey", "--lang", "plain", "x"]).unwrap().lang, Some(LangArg(None)));
        let err = parse(&["codey", "--lang", "cobol", "x"]).unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn file_is_required() {
        assert_eq!(parse(&["codey"]).unwrap_err().exit_code(), 2);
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
        assert_eq!(window_title(&f, false, false), "main.rs — ~/src/codey/src — (invalid UTF-8)");
    }

    #[test]
    fn diff_flag() {
        let a = parse(&["codey", "--diff"]).unwrap();
        assert!(a.diff && a.file.is_none());
        let a = parse(&["codey", "--diff", "src"]).unwrap();
        assert_eq!(a.file.as_deref(), Some(Path::new("src")));
        assert!(parse(&["codey", "--diff", "--lang", "rust"]).is_ok());
        assert_eq!(parse(&["codey", "--diff", "--line", "3"]).unwrap_err().exit_code(), 2);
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
    fn lang_flag_requires_a_value() {
        assert_eq!(parse(&["codey", "x", "--lang"]).unwrap_err().exit_code(), 2);
    }
}
