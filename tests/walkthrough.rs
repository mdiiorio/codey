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

/// Bands of solid colour down one column near the right edge, past the end of
/// the fixture's lines and clear of the scrollbar: `(top, height)` of each run
/// that isn't the background. The current-line highlight is one; the status
/// bar (and the find bar, when open) are others.
fn bands(image: &RgbaImage) -> Vec<(u32, u32)> {
    let x = image.width() * 9 / 10;
    let column: Vec<[u8; 4]> = (0..image.height()).map(|y| image.get_pixel(x, y).0).collect();
    // The background is the most common colour in the column.
    let mut counts = std::collections::HashMap::new();
    for c in &column {
        *counts.entry(*c).or_insert(0usize) += 1;
    }
    let background = *counts.iter().max_by_key(|(_, n)| **n).unwrap().0;

    let mut runs = Vec::new();
    let mut y = 0;
    while y < column.len() {
        let colour = column[y];
        let start = y;
        while y < column.len() && column[y] == colour {
            y += 1;
        }
        // Skip anti-aliased edges and borders.
        if colour != background && y - start >= 5 {
            runs.push((start as u32, (y - start) as u32));
        }
    }
    runs
}

/// The current-line highlight: the band that doesn't touch the top or bottom
/// edge (status bar, find bar). Returns its top and height.
fn current_line(image: &RgbaImage, name: &str) -> (u32, u32) {
    let inner: Vec<_> = bands(image)
        .into_iter()
        .filter(|&(top, h)| top > 0 && top + h < image.height())
        .collect();
    assert_eq!(inner.len(), 1, "{name}: expected one current-line band, found {inner:?}");
    inner[0]
}

#[test]
fn vi_keys_move_the_cursor_and_view() {
    let out = out_dir("walkthrough-vi");
    let run = codey(&[
        "tests/walkthrough/sample.rs",
        "--script",
        "tests/walkthrough/vi.txt",
        "--script-out",
        out.to_str().unwrap(),
    ]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    for line in results.lines() {
        assert!(line.contains("-> ok"), "{results}");
    }

    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    let (motion, halfpage, pin_top, pin_bottom, find) =
        (shot("motion"), shot("halfpage"), shot("pin_top"), shot("pin_bottom"), shot("find"));

    // j j j l l w w: line 5, the fifth row from the top.
    let (top, line_height) = current_line(&motion, "motion");
    assert_eq!(top / line_height, 4, "motion: band at y={top}, line height {line_height}");

    // ctrl-d moves the view, and the cursor with it.
    assert!(halfpage != motion, "ctrl-d changed nothing");
    current_line(&halfpage, "halfpage");

    // ctrl-e past the cursor pins it to the top row.
    let (top, h) = current_line(&pin_top, "pin_top");
    assert!(top < h, "pin_top: band at y={top}, not on the top row");

    // ctrl-y past the cursor pins it to the bottom row, just above the status bar.
    let (top, h) = current_line(&pin_bottom, "pin_bottom");
    let status_top = bands(&pin_bottom).last().unwrap().0;
    assert!(status_top - (top + h) < h, "pin_bottom: band ends at y={}, status bar at {status_top}", top + h);

    // / opens the find bar across the top and focuses its input, so the
    // editor stops drawing its current-line highlight.
    let top_strip = |image: &RgbaImage| -> Vec<[u8; 4]> {
        (0..h).flat_map(|y| (0..image.width()).map(move |x| (x, y))).map(|(x, y)| image.get_pixel(x, y).0).collect()
    };
    assert!(top_strip(&find) != top_strip(&pin_bottom), "/ drew nothing at the top");
    let inner = bands(&find).into_iter().filter(|&(t, bh)| t > 0 && t + bh < find.height()).count();
    assert_eq!(inner, 0, "/ left the editor focused (current-line band still drawn)");
}
