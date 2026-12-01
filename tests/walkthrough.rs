//! Drives the real binary with a walkthrough script and checks its screenshots.
//! Needs a window server, so it only runs with `--features walkthrough`.
#![cfg(feature = "walkthrough")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use image::RgbaImage;

fn codey(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_codey"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(args)
        .output()
        .expect("run codey")
}

fn out_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// A blank or single-colour frame means nothing was drawn.
fn distinct_colours(image: &RgbaImage) -> usize {
    let mut colours: Vec<[u8; 4]> = image.pixels().map(|p| p.0).collect();
    colours.sort_unstable();
    colours.dedup();
    colours.len()
}

#[test]
fn smoke_script_takes_screenshots() {
    let out = out_dir("walkthrough-smoke");
    let run = codey(&[
        "tests/walkthrough/sample.rs",
        "--script",
        "tests/walkthrough/smoke.txt",
        "--script-out",
        out.to_str().unwrap(),
    ]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));

    assert_eq!(results.lines().count(), 8, "{results}");
    for line in results.lines() {
        assert!(line.contains("-> ok"), "{results}");
    }

    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    let (open, paged, find) = (shot("open"), shot("paged"), shot("find"));
    for (name, image) in [("open", &open), ("paged", &paged), ("find", &find)] {
        assert!(image.width() >= 800 && image.height() >= 600, "{name}: {}x{}", image.width(), image.height());
        // Highlighted code has many colours; plain text would have few, a blank frame one.
        assert!(distinct_colours(image) > 50, "{name} looks blank or unhighlighted");
    }
    // Each command must change what is drawn. There are no stored reference
    // images: screenshots repeat exactly on one machine, but that is untested across machines.
    assert!(open != paged, "pagedown changed nothing");
    assert!(paged != find, "cmd-f changed nothing");
}

#[test]
fn bad_script_fails_before_the_window_opens() {
    let dir = out_dir("walkthrough-bad");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("bad.txt");
    std::fs::write(&script, "wait 1\nfrobnicate\n").unwrap();

    let run = codey(&["tests/walkthrough/sample.rs", "--script", script.to_str().unwrap()]);
    assert_eq!(run.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&run.stderr).contains("line 2"));
}
