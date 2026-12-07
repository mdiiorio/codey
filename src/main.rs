mod diff;
mod dir;
mod file;
mod fuzzy;
mod git;
mod handoff;
mod index;
mod language;
mod open;
mod quick_open;
mod state;
mod symbols;
mod vi;
mod viewer;
mod watch;
#[cfg(feature = "walkthrough")]
mod walkthrough;

use std::ffi::OsString;
use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;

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
    let bundle = handoff::bundle();
    // macOS starts the app with no arguments (or an old `-psn_` one) and
    // stdin not a terminal; `codey` typed with no arguments is a usage error.
    let user_args = std::env::args_os().skip(1).filter(|a| !a.to_string_lossy().starts_with("-psn_")).count();
    if bundle.is_some() && user_args == 0 && !std::io::stdin().is_terminal() {
        log_panics();
        viewer::run(None, memory(&None), None, viewer::Mode::App);
        return ExitCode::SUCCESS;
    }

    let args = Args::parse_from(rewrite_plus_line(std::env::args_os()));
    // Loaded first so a bad script is reported before any other work.
    let script = match load_script(&args) {
        Ok(script) => script,
        Err(code) => return code,
    };
    let lang = open::lang_name(args.lang.map(|l| l.0));
    let resolved = if args.diff {
        let path = args.file.clone().unwrap_or_else(|| PathBuf::from("."));
        open::resolve_diff(&path, lang)
    } else {
        let file = args.file.as_deref().expect("clap requires FILE without --diff");
        let Target { path, line: path_line } = resolve_target(file, |p| p.exists());
        if path.is_dir() && args.line.is_some() {
            eprintln!("codey: --line needs a file, not a directory");
            return ExitCode::from(2);
        }
        open::resolve_path(&path, args.line.or(path_line), lang)
    };
    let resolved = match resolved {
        Ok(resolved) => resolved,
        Err(failure) => {
            eprintln!("codey: {}", failure.message);
            return ExitCode::from(failure.code);
        }
    };

    // Inside Codey.app: hand the request to the running app (starting it
    // if needed) and return. A scripted run keeps its window here.
    if let (Some(app), None) = (&bundle, &script) {
        return match handoff::send(app, &handoff::to_url(&resolved.request)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("codey: {err}");
                ExitCode::from(1)
            }
        };
    }

    // A binary outside a bundle (built by cargo) runs its own window, and
    // quits when the window closes.
    let config = match open::dir_config(resolved.request, resolved.start) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("codey: {err}");
            return ExitCode::from(1);
        }
    };
    let memory = memory(&script);
    viewer::run(Some(config), memory, script, viewer::Mode::Single);
    ExitCode::SUCCESS
}

/// The app has no terminal, and a panic inside an AppKit callback aborts
/// with a crash report that leaves out the panic's message. Append the
/// message and a backtrace to `~/Library/Logs/Codey/panic.log` too, so a
/// crash can be traced to its cause.
fn log_panics() {
    let Some(home) = std::env::var_os("HOME") else { return };
    let dir = PathBuf::from(home).join("Library/Logs/Codey");
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write as _;
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut log) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("panic.log")) {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let thread = std::thread::current();
            let _ = writeln!(
                log,
                "--- codey {} at unix time {secs}, thread '{}'\n{info}\n{}",
                env!("CARGO_PKG_VERSION"),
                thread.name().unwrap_or("?"),
                std::backtrace::Backtrace::force_capture(),
            );
        }
        default(info);
    }));
}

/// Where window frames and the tree width are kept. A scripted run keeps
/// nothing unless `CODEY_STATE_DIR` points it somewhere, so its screenshots
/// don't depend on earlier runs.
fn memory(script: &viewer::Script) -> viewer::Memory {
    let keep = script.is_none() || std::env::var_os(state::DIR_VAR).is_some();
    viewer::Memory { path: if keep { state::path() } else { None } }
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
    fn diff_flag() {
        let a = parse(&["codey", "--diff"]).unwrap();
        assert!(a.diff && a.file.is_none());
        let a = parse(&["codey", "--diff", "src"]).unwrap();
        assert_eq!(a.file.as_deref(), Some(Path::new("src")));
        assert!(parse(&["codey", "--diff", "--lang", "rust"]).is_ok());
        assert_eq!(parse(&["codey", "--diff", "--line", "3"]).unwrap_err().exit_code(), 2);
    }

    #[test]
    fn lang_flag_requires_a_value() {
        assert_eq!(parse(&["codey", "x", "--lang"]).unwrap_err().exit_code(), 2);
    }
}
