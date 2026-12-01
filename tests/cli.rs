//! Errors that are reported before any window opens, checked on the real binary.

use std::process::Command;

#[test]
fn line_with_a_directory_is_a_usage_error() {
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["src", "--line", "3"])
        .output()
        .expect("run codey");
    assert_eq!(run.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&run.stderr).trim(), "codey: --line needs a file, not a directory");
}
