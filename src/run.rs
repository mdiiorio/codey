//! Running a script of the user's from the window (⌘G lists [`SCRIPTS`] to
//! choose from). No GPUI here, so it can be tested on its own.
//!
//! The script is expected to start something (an app) and return, so its
//! output isn't shown: it goes nowhere, except that standard error is kept in
//! a file to say why it failed. A file, not a pipe, because a program the
//! script leaves running inherits it, and a pipe would stay open until that
//! program quits.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

/// The scripts ⌘G offers, run from the window's directory.
pub const SCRIPTS: &[&str] = &["./run.sh", "./unreal-editor.sh"];

#[cfg(test)]
const SCRIPT: &str = "./run.sh";

/// How a run ended, for the status bar.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It exited 0.
    Ran,
    /// There is no such file in the directory.
    Missing,
    /// It exited non-zero (or was killed: `None`), with the last line it
    /// wrote to standard error, if any.
    Failed { code: Option<i32>, message: Option<String> },
    /// It couldn't be started at all.
    NotStarted(String),
}

impl Outcome {
    /// What the status bar says.
    pub fn status(&self, script: &str) -> String {
        match self {
            Outcome::Ran => format!("Ran {script}"),
            Outcome::Missing => format!("No {script} in this folder"),
            Outcome::Failed { code, message } => {
                let how = code.map_or("was stopped".to_string(), |c| format!("failed (exit {c})"));
                match message {
                    Some(message) => format!("{script} {how}: {message}"),
                    None => format!("{script} {how}"),
                }
            }
            Outcome::NotStarted(err) => format!("Can't run {script}: {err}"),
        }
    }
}

/// Runs `script` in `dir` through the user's login shell, so it gets the same
/// `PATH` as the terminal even when codey was started from the Dock, and
/// waits for it. Blocks: call it off the UI thread.
pub fn run(dir: &Path, script: &str) -> Outcome {
    if !dir.join(script).is_file() {
        return Outcome::Missing;
    }
    let shell = std::env::var_os("SHELL").filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
    static RUNS: AtomicU32 = AtomicU32::new(0);
    let errors = std::env::temp_dir().join(format!("codey-run-{}-{}.err", std::process::id(), RUNS.fetch_add(1, Ordering::Relaxed)));
    let stderr = match std::fs::File::create(&errors) {
        Ok(file) => Stdio::from(file),
        Err(_) => Stdio::null(),
    };
    // `exec`: the shell becomes the script, so the exit code is the script's.
    let status = Command::new(&shell)
        .args(["-l", "-c", &format!("exec {script}")])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .status();
    let message = std::fs::read_to_string(&errors).ok().and_then(|text| last_line(&text));
    let _ = std::fs::remove_file(&errors);
    match status {
        Ok(status) if status.success() => Outcome::Ran,
        Ok(status) => Outcome::Failed { code: status.code(), message },
        Err(err) => Outcome::NotStarted(err.to_string()),
    }
}

/// The last line with something on it, trimmed and kept short.
fn last_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    Some(if line.chars().count() > 120 { line.chars().take(119).chain(['…']).collect() } else { line.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn dir_with(name: &str, script: Option<(&str, u32)>) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("codey-run-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        if let Some((text, mode)) = script {
            let path = dir.join("run.sh");
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        dir
    }

    #[test]
    fn runs_in_the_directory() {
        let dir = dir_with("ok", Some(("#!/bin/sh\necho hi\ntouch ran-here\n", 0o755)));
        assert_eq!(run(&dir, SCRIPT), Outcome::Ran);
        assert!(dir.join("ran-here").exists(), "not run in the directory");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failures_say_why() {
        let dir = dir_with("fail", Some(("#!/bin/sh\necho working\necho 'no such target' >&2\nexit 3\n", 0o755)));
        assert_eq!(run(&dir, SCRIPT), Outcome::Failed { code: Some(3), message: Some("no such target".into()) });
        std::fs::remove_dir_all(&dir).unwrap();

        let dir = dir_with("missing", None);
        assert_eq!(run(&dir, SCRIPT), Outcome::Missing);
        std::fs::remove_dir_all(&dir).unwrap();

        // Not executable: the shell refuses it (126).
        let dir = dir_with("mode", Some(("#!/bin/sh\n", 0o644)));
        assert!(matches!(run(&dir, SCRIPT), Outcome::Failed { code: Some(126), .. }));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_program_left_running_doesnt_hold_it_up() {
        // The script starts something that outlives it, writing to standard error.
        let dir = dir_with("background", Some(("#!/bin/sh\n(sleep 5; echo late >&2) &\nexit 0\n", 0o755)));
        let started = std::time::Instant::now();
        assert_eq!(run(&dir, SCRIPT), Outcome::Ran);
        assert!(started.elapsed() < std::time::Duration::from_secs(4), "waited for the program the script started");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn status_text() {
        assert_eq!(Outcome::Ran.status(SCRIPT), "Ran ./run.sh");
        assert_eq!(Outcome::Missing.status(SCRIPT), "No ./run.sh in this folder");
        assert_eq!(Outcome::Failed { code: Some(1), message: Some("boom".into()) }.status(SCRIPT), "./run.sh failed (exit 1): boom");
        assert_eq!(Outcome::Failed { code: None, message: None }.status(SCRIPT), "./run.sh was stopped");
        assert_eq!(last_line("a\nb  \n\n"), Some("b".into()));
        assert_eq!(last_line("x".repeat(200).as_str()).unwrap().chars().count(), 120);
    }
}
