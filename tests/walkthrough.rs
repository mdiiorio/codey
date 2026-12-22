//! Drives the real binary with a walkthrough script and checks its screenshots.
//! Needs a window server, so it only runs with `--features walkthrough`.
#![cfg(feature = "walkthrough")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use image::RgbaImage;

fn codey(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_codey")).current_dir(env!("CARGO_MANIFEST_DIR")).args(args).output().expect("run codey")
}

fn out_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// The file pane of a directory window: everything right of the tree.
fn pane(image: &RgbaImage) -> RgbaImage {
    image::imageops::crop_imm(image, 270, 0, image.width() - 270, image.height()).to_image()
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
    let run = codey(&["tests/walkthrough/sample.rs", "--script", "tests/walkthrough/smoke.txt", "--script-out", out.to_str().unwrap()]);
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
fn directory_shows_a_tree_and_opens_files() {
    let out = out_dir("walkthrough-tree");
    let run = codey(&["tests/walkthrough/tree", "--script", "tests/walkthrough/tree.txt", "--script-out", out.to_str().unwrap()]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    for line in results.lines() {
        assert!(line.contains("-> ok"), "{results}");
    }

    // A key nothing handled means the keyboard focus was lost, as it once was on an empty changed list.
    assert!(!results.contains("(not handled)"), "{results}");

    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    let (start, nested, rust, collapsed) = (shot("start"), shot("nested"), shot("rust"), shot("collapsed"));

    // The selection stops at the first and last rows instead of wrapping around.
    assert!(shot("top_again") == start, "k or up on the first row moved the selection");
    assert!(shot("last") != start, "G didn't move the selection");
    assert!(shot("last_again") == shot("last"), "j or down on the last row moved the selection");

    // Moving the selection opens nothing; g o and a click do.
    let moved = shot("moved");
    assert!(moved != start, "j didn't move the selection");
    assert!(distinct_colours(&moved) < distinct_colours(&nested), "moving onto docs/guide.md opened it");
    assert!(pane(&shot("moved_again")) == pane(&nested), "moving onto alpha.rs changed the shown file");
    assert!(pane(&rust) != pane(&nested), "clicking alpha.rs didn't open it");
    // Only the tree and a hint at first; the Rust file brings highlighting colours.
    assert!(distinct_colours(&rust) > distinct_colours(&start) + 50, "alpha.rs looks unhighlighted");

    // Escape hands the keys to the file, and cmd-1 hands them back to the tree.
    assert!(pane(&shot("in_file")) != pane(&rust), "j after Escape didn't move the file's cursor");
    assert!(pane(&shot("back_in_tree")) == pane(&shot("in_file")), "k after cmd-1 went to the file");
    assert!(shot("back_in_tree") != shot("in_file"), "k after cmd-1 didn't move the tree selection");
    assert!(collapsed != shot("back_in_tree"), "clicking docs changed nothing");

    // cmd-0 swaps the list for the changed files; cmd-1 and the All tab swap it back.
    assert!(shot("changed") != collapsed, "cmd-0 changed nothing");
    assert!(shot("changed_again") == shot("changed"), "a second cmd-0 toggled back");
    assert!(shot("all_again") != shot("changed"), "clicking the All tab changed nothing");
    assert!(shot("all_by_key") == shot("all_again"), "cmd-1 didn't return to the all-files list");

    // The vi / NERDTree keys.
    assert!(shot("expanded_l") != shot("all_by_key"), "g g and l didn't expand docs");
    assert!(shot("parent") == shot("expanded_l"), "p didn't go back to docs");
    assert!(shot("closed") != shot("parent"), "x didn't collapse docs");
    assert!(shot("refreshed") == shot("closed"), "R moved something in an unchanged directory");
    assert!(shot("collapsed_h") == shot("closed"), "l then h didn't end collapsed");
    assert!(pane(&shot("before_open")) == pane(&shot("closed")), "o on a directory changed the shown file");
    assert!(pane(&shot("after_open")) != pane(&shot("before_open")), "o on a file didn't open it");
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
    // Clear of the text and the scrollbar, and between the find bar's match
    // count and its close button, which sit a fixed distance from the right.
    let x = image.width() - 100;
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
        // Skip anti-aliased edges and borders, and the tabs above the editor.
        if colour != background && y - start >= 5 && start as u32 >= EDITOR_TOP {
            runs.push((start as u32, (y - start) as u32));
        }
    }
    // The status bar is one band, though the breadcrumb's text can cross the
    // column and split it.
    let bar = image.height() - STATUS_BAR_HEIGHT;
    if let Some(first) = runs.iter().position(|&(top, _)| top >= bar) {
        let top = runs[first].0;
        runs.truncate(first);
        runs.push((top, image.height() - top));
    }
    runs
}

/// Rows at the bottom of the window taken by the status bar, at most.
const STATUS_BAR_HEIGHT: u32 = 30;

/// Rows above the status bar where the editor's horizontal scrollbar is drawn.
const SCROLLBAR_HEIGHT: u32 = 10;

/// Where the editor starts: below the Code and Terminal tabs.
const EDITOR_TOP: u32 = 38;

/// The editor row a band starting at `top` is on, counted from 0.
fn row_of(top: u32, line_height: u32) -> u32 {
    (top - EDITOR_TOP) / line_height
}

/// The current-line highlight: the band that doesn't touch the top or bottom
/// edge (status bar, find bar) and isn't the horizontal scrollbar, which shows
/// under the cursor's line when that is the last one in view. Returns its top
/// and height.
fn current_line(image: &RgbaImage, name: &str) -> (u32, u32) {
    let scrollbar = image.height() - STATUS_BAR_HEIGHT - SCROLLBAR_HEIGHT;
    let inner: Vec<_> =
        bands(image).into_iter().filter(|&(top, h)| top > EDITOR_TOP && top < scrollbar && top + h < image.height()).collect();
    assert_eq!(inner.len(), 1, "{name}: expected one current-line band, found {inner:?}");
    inner[0]
}

#[test]
fn vi_keys_move_the_cursor_and_view() {
    let out = out_dir("walkthrough-vi");
    let run = codey(&["tests/walkthrough/sample.rs", "--script", "tests/walkthrough/vi.txt", "--script-out", out.to_str().unwrap()]);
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
    assert_eq!(row_of(top, line_height), 4, "motion: band at y={top}, line height {line_height}");

    // ctrl-d moves the view, and the cursor with it.
    assert!(halfpage != motion, "ctrl-d changed nothing");
    current_line(&halfpage, "halfpage");

    // ctrl-e past the cursor pins it to the top row.
    let (top, h) = current_line(&pin_top, "pin_top");
    assert!(top < EDITOR_TOP + h, "pin_top: band at y={top}, not on the top row");

    // ctrl-y past the cursor pins it to the bottom row, just above the status bar.
    let (top, h) = current_line(&pin_bottom, "pin_bottom");
    let status_top = bands(&pin_bottom).last().unwrap().0;
    assert!(status_top - (top + h) < h, "pin_bottom: band ends at y={}, status bar at {status_top}", top + h);

    // / opens the find bar across the top and focuses its input, so the
    // editor stops drawing its current-line highlight.
    let top_strip = |image: &RgbaImage| -> Vec<[u8; 4]> {
        (EDITOR_TOP..EDITOR_TOP + h).flat_map(|y| (0..image.width()).map(move |x| (x, y))).map(|(x, y)| image.get_pixel(x, y).0).collect()
    };
    assert!(top_strip(&find) != top_strip(&pin_bottom), "/ drew nothing at the top");
    let inner = bands(&find).into_iter().filter(|&(t, bh)| t > EDITOR_TOP && t + bh < find.height()).count();
    assert_eq!(inner, 0, "/ left the editor focused (current-line band still drawn)");
}

#[test]
fn quick_open_finds_and_opens_files() {
    let out = out_dir("walkthrough-quick-open");
    let run = codey(&["tests/walkthrough/tree", "--script", "tests/walkthrough/quick_open.txt", "--script-out", out.to_str().unwrap()]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    for line in results.lines() {
        assert!(line.contains("-> ok"), "{results}");
    }
    // Every key reached the panel: typing, arrows, Enter and Escape.
    assert!(!results.contains("not handled"), "{results}");

    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    assert!(shot("empty") != shot("start"), "cmd-o drew nothing");
    assert!(shot("typed") != shot("empty"), "typing listed nothing");
    // Enter opened the match: highlighted text in the pane.
    let guide = shot("guide");
    assert!(distinct_colours(&pane(&guide)) > distinct_colours(&pane(&shot("start"))) + 20, "Enter didn't open guide.md");
    assert!(pane(&shot("alpha")) != pane(&guide), "the second search didn't open alpha.rs");
    assert!(shot("none") != shot("recent"), "a query with no match changed nothing");
    // Escape closes the panel and gives the file back the keys.
    assert!(shot("closed") == shot("alpha"), "Escape left something drawn");
    assert!(pane(&shot("moved")) != pane(&shot("closed")), "j after Escape didn't move the file's cursor");
    // Down moves the selection and stops at the last row; Enter opens the selected row.
    assert!(shot("second") != shot("both"), "down didn't move the selection");
    assert!(shot("second_again") == shot("second"), "down on the last row moved the selection");
    // cmd-k and cmd-j move it like up and down.
    assert!(shot("up_k") == shot("both"), "cmd-k didn't select the first row again");
    assert!(shot("down_j") == shot("second"), "cmd-j didn't select the second row again");
    assert!(pane(&shot("guide_again")) == pane(&guide), "Enter on the second row didn't open guide.md");
    assert!(shot("clicked") == shot("guide_again"), "a click outside left the panel open");
}

#[test]
fn find_in_files_lists_previews_and_opens_lines() {
    let out = out_dir("walkthrough-find-in-files");
    let run = codey(&["tests/walkthrough/tree", "--script", "tests/walkthrough/find_in_files.txt", "--script-out", out.to_str().unwrap()]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    for line in results.lines() {
        assert!(line.contains("-> ok"), "{results}");
    }
    assert!(!results.contains("not handled"), "{results}");

    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    assert!(shot("empty") != shot("start"), "cmd-shift-f drew nothing");
    // The matches and a highlighted preview of the first.
    let typed = shot("typed");
    assert!(distinct_colours(&typed) > distinct_colours(&shot("empty")) + 20, "typing listed and previewed nothing");
    assert!(shot("second") != typed, "down didn't move the selection");
    assert!(shot("second_again") == shot("second"), "down on the last row moved the selection");
    // The field kept the keys after the preview was shown.
    assert!(shot("none") != shot("second"), "typing after down changed nothing");
    assert!(shot("closed") == shot("start"), "Escape left something drawn");
    // Reopened, the field holds the last search (selected: typing `origin`
    // replaces it, or nothing below would match).
    assert!(shot("reopened") != shot("empty"), "reopening showed an empty field");
    // Enter on the second `origin` line opened alpha.rs.
    let opened = shot("opened");
    assert!(distinct_colours(&pane(&opened)) > distinct_colours(&pane(&shot("start"))) + 20, "Enter didn't open alpha.rs");
}

#[test]
fn go_to_symbol_lists_and_jumps_to_symbols() {
    let out = out_dir("walkthrough-symbols");
    let run = codey(&["tests/walkthrough/sample.rs", "--script", "tests/walkthrough/symbols.txt", "--script-out", out.to_str().unwrap()]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    for line in results.lines() {
        assert!(line.contains("-> ok"), "{results}");
    }
    assert!(!results.contains("not handled"), "{results}");

    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    assert!(shot("outline") != shot("start"), "cmd-r drew nothing");
    assert!(shot("typed") != shot("outline"), "typing changed nothing");
    // Enter put `pub struct Shape10` (line 137) on the fourth row, as a --line target.
    let jumped = shot("jumped");
    let (top, line_height) = current_line(&jumped, "jumped");
    assert_eq!(row_of(top, line_height), 3, "jumped: band at y={top}, line height {line_height}");
    assert!(pane(&jumped) != pane(&shot("start")), "Enter didn't move the view");
    // The second cmd-r selects the symbol at the cursor, so the list scrolls.
    assert!(shot("again") != shot("outline"), "the outline didn't follow the cursor");
    // Page down moves a page of rows, further than down; page up comes back.
    assert!(shot("down1") != shot("again"), "down didn't move the selection");
    assert!(shot("paged") != shot("again"), "pagedown didn't move the selection");
    assert!(shot("paged") != shot("down1"), "pagedown moved only one row");
    assert!(shot("paged_back") != shot("paged"), "pageup didn't move the selection");
    // Where the panel floats. The caret blinks, so whole frames can differ;
    // it sits left of this area.
    let panel = |image: &RgbaImage| image::imageops::crop_imm(image, 330, 60, 620, 400).to_image();
    let closed = shot("closed");
    assert!(panel(&closed) == panel(&jumped), "Escape left the panel drawn");
    assert_eq!(current_line(&closed, "closed"), (top, line_height), "Escape moved the cursor");
    // cmd-r over quick open swaps the panel, and Escape gives the file the keys back.
    assert!(panel(&shot("switched")) != panel(&shot("files")), "cmd-r didn't replace quick open");
    assert!(panel(&shot("switched")) == panel(&shot("again")), "cmd-r over quick open drew another list");
    let closed_again = shot("closed_again");
    assert!(panel(&closed_again) == panel(&jumped), "Escape after the swap left the panel drawn");
    assert_eq!(current_line(&closed_again, "closed_again"), (top, line_height), "the file lost the keys");
}

#[test]
fn breadcrumb_follows_the_cursor() {
    let out = out_dir("walkthrough-breadcrumb");
    // A copy outside any repository: in one, the branch takes the right end of the status bar.
    let dir = std::env::temp_dir().join(format!("codey-breadcrumb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sample = dir.join("sample.rs");
    std::fs::copy("tests/walkthrough/sample.rs", &sample).unwrap();
    let run = codey(&[sample.to_str().unwrap(), "--script", "tests/walkthrough/breadcrumb.txt", "--script-out", out.to_str().unwrap()]);
    let _ = std::fs::remove_dir_all(&dir);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    for line in results.lines() {
        assert!(line.contains("-> ok"), "{results}");
    }
    // The right end of the status bar, where the breadcrumb goes.
    let crumb = |name: &str| {
        let image = image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
        let (w, h) = (image.width(), image.height());
        image::imageops::crop_imm(&image, w - 500, h - 24, 500, 24).to_image()
    };
    let (top, on_struct, on_impl, in_method) = (crumb("top"), crumb("struct"), crumb("impl"), crumb("method"));
    assert!(distinct_colours(&top) < 4, "a breadcrumb on line 1, a comment");
    assert!(distinct_colours(&on_struct) > 4, "no breadcrumb on `pub struct Shape10`");
    assert!(on_impl != on_struct, "the breadcrumb didn't change at the impl");
    assert!(in_method != on_impl, "the breadcrumb didn't change inside area()");
}

#[test]
fn file_opens_in_its_repository_at_the_line() {
    let out = out_dir("walkthrough-line");
    let script = out_dir("walkthrough-line-script").with_extension("txt");
    std::fs::write(&script, "wait 1\nshot open\nquit\n").unwrap();
    let run = codey(&["tests/walkthrough/sample.rs:60", "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));

    let image = image::open(out.join("open.png")).unwrap().to_rgba8();
    // The tree is there, and the file is in the pane right of it.
    assert!(distinct_colours(&pane(&image)) > 50, "file pane looks blank or unhighlighted");
    // Line 60 is placed with 3 lines above it: the fourth row.
    let (top, line_height) = current_line(&image, "open");
    assert_eq!(row_of(top, line_height), 3, "band at y={top}, line height {line_height}");
}

/// Bands in one column of a diff screenshot that don't touch the top or
/// bottom edge (headers, status bar): changed-line bands and the current line.
fn inner_bands_at(image: &RgbaImage, x: u32) -> Vec<(u32, u32)> {
    let column: Vec<[u8; 4]> = (0..image.height()).map(|y| image.get_pixel(x, y).0).collect();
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
        let (top, h) = (start as u32, (y - start) as u32);
        if colour != background && h >= 5 && top > EDITOR_TOP && top + h < image.height() {
            runs.push((top, h));
        }
    }
    runs
}

/// A throwaway repository holding the fixture with one line changed far
/// enough down that `--diff` opens scrolled.
fn diff_fixture(name: &str) -> PathBuf {
    git_fixture(name, |sample| {
        let changed = sample.replacen("self.side * 4.0", "self.side * 40.0", 1);
        assert_ne!(changed, sample, "fixture line to change not found");
        changed
    })
}

/// A repository with `sample.rs` committed, then changed by `edit` in the
/// working tree.
fn git_fixture(name: &str, edit: impl Fn(&str) -> String) -> PathBuf {
    let repo = out_dir(name);
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .expect("run git")
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    let sample = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/walkthrough/sample.rs")).unwrap();
    git(&["init", "-q"]);
    std::fs::write(repo.join("sample.rs"), &sample).unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base"]);
    std::fs::write(repo.join("sample.rs"), edit(&sample)).unwrap();
    repo
}

/// Stepping from a file that doesn't wrap to one that does (Markdown) loads
/// it into the editor hidden behind the diff pane. The editor used to turn
/// soft wrap on before taking the new text, which left its wrap map holding
/// the old file's lines; drawing it after ⌘D then panicked (an abort, as it
/// happened under a key press).
#[test]
fn stepping_into_a_wrapped_file_then_toggling_the_diff() {
    // ⇧F7 at b.rs's first change steps back to a.md, at its last change.
    step_then_toggle_the_diff("walkthrough-wrap-step", "b.rs", "key shift-f7\nwait 0.3\nkey b");
}

/// The other way: from a long wrapped file to a shorter one that doesn't wrap,
/// both loaded into the editor before it was ever drawn. The wrap map kept
/// the Markdown's lines past the end of the shorter text, and drawing them
/// panicked.
#[test]
fn stepping_out_of_a_wrapped_file_then_toggling_the_diff() {
    // ⇧F7 at a.md's first change steps back to 0.rs.
    step_then_toggle_the_diff("walkthrough-wrap-step-out", "a.md", "key shift-f7");
}

/// Open `file` of a repository with a wrapped file (a.md) between two that
/// aren't (0.rs, short, and b.rs) as a diff, run `step`, then draw the editor
/// for the first time with ⌘D.
fn step_then_toggle_the_diff(name: &str, file: &str, step: &str) {
    let repo = out_dir(&format!("{name}-repo"));
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .expect("run git")
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    let long = "word ".repeat(80);
    let md = |changed: fn(usize) -> bool, sections: usize| -> String {
        (0..sections)
            .map(|i| format!("# Heading {i}\n\n{long}{} {i}\n", if changed(i) { "changed" } else { "line" }))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let rs = |n: usize, twice: fn(usize) -> bool| -> String {
        (0..n).map(|i| format!("fn f{i}() {{ {} }}\n", if twice(i) { i * 2 } else { i })).collect()
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("0.rs"), rs(5, |_| false)).unwrap();
    std::fs::write(repo.join("a.md"), md(|_| false, 40)).unwrap();
    std::fs::write(repo.join("b.rs"), rs(200, |_| false)).unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base"]);
    std::fs::write(repo.join("0.rs"), rs(5, |i| i == 2)).unwrap();
    std::fs::write(repo.join("a.md"), md(|i| i % 7 == 0, 30)).unwrap();
    std::fs::write(repo.join("b.rs"), rs(150, |i| i % 9 == 0)).unwrap();

    let out = out_dir(name);
    let script = out_dir(&format!("{name}-script")).with_extension("txt");
    std::fs::write(&script, format!("wait 1.2\n{step}\nwait 0.3\nkey cmd-d\nwait 0.3\nclick 500 300\nwait 0.3\nshot editor\nquit\n"))
        .unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .current_dir(&repo)
        .args([file, "--diff", "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()])
        .output()
        .expect("run codey");
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
}

#[test]
fn diff_sides_stay_level_when_the_cursor_moves() {
    let repo = diff_fixture("walkthrough-diff-repo");
    let out = out_dir("walkthrough-diff");
    let script = out_dir("walkthrough-diff-script").with_extension("txt");
    // `down` then `w`: before the fix the cursor was still on line 1, so `w`
    // made the editor jump that side back to the top and the other side
    // stayed put.
    // Then ⌘D twice: to the editor and back to the diff.
    std::fs::write(
        &script,
        "wait 1.5\nshot open\nkey down\nkey w\nwait 0.4\nshot moved\nkey cmd-d\nwait 0.4\nshot editor\nkey cmd-d\nwait 0.4\nshot again\nquit\n",
    )
    .unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .current_dir(&repo)
        .args(["--diff", "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()])
        .output()
        .expect("run codey");
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));

    // The window is 1400 wide: the tree to 260, the HEAD side to about 830,
    // then the working tree.
    let mut left_tops = Vec::new();
    let mut right_green = Vec::new();
    for name in ["open", "moved", "again"] {
        let image = image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
        let w = image.width();
        // Right of the text in each pane, clear of the scrollbars.
        let left = inner_bands_at(&image, w * 55 / 100);
        let right = inner_bands_at(&image, w * 95 / 100);
        assert_eq!(left.len(), 1, "{name}: expected one removed-line band on the left, found {left:?}");
        let (top, _) = left[0];
        assert!(right.iter().any(|&(t, _)| t == top), "{name}: sides out of step; left band at y={top}, right bands {right:?}");
        left_tops.push(top);
        let image_green = |y: u32| {
            let [r, g, _, _] = image.get_pixel(w * 95 / 100, y).0;
            g as i32 - r as i32
        };
        right_green.push(image_green(top + 1));
    }
    // The cursor starts on the changed line, whose green is then darker than
    // after ↓ moved it off (the editor's grey current-line band would hide it).
    assert!(
        right_green[0] > right_green[1] + 5,
        "the changed line with the cursor should be a darker green: {right_green:?} (open, moved)"
    );
    // ⌘D to the editor and back keeps the change where it was on screen.
    assert_eq!(left_tops[1], left_tops[2], "the change moved after ⌘D twice");
    let editor = image::open(out.join("editor.png")).unwrap().to_rgba8();
    let w = editor.width();
    let red = |x: u32, y: u32| {
        let [r, g, _, _] = editor.get_pixel(x, y).0;
        r as i32 - g as i32 > 20
    };
    assert!(!(0..editor.height()).any(|y| red(w * 55 / 100, y)), "⌘D left the diff's removed-line band on screen");

    // "4.0" became "40.0": within the changed line, the changed word has a
    // darker band than the line (light red about 28 redder than green, dark
    // about 55; green likewise). Sampled at the row's top edge, above the
    // glyphs, so text colours don't count.
    let image = image::open(out.join("open.png")).unwrap().to_rgba8();
    let w = image.width();
    let top = inner_bands_at(&image, w * 55 / 100)[0].0 + 1;
    let tint = |x: u32, red: bool| {
        let [r, g, _, _] = image.get_pixel(x, top).0;
        if red { r as i32 - g as i32 } else { g as i32 - r as i32 }
    };
    let strong = |xs: std::ops::Range<u32>, red: bool| xs.filter(|&x| tint(x, red) > 40).count();
    assert!(tint(w * 55 / 100, true) < 40, "the line band itself should be light");
    assert!(strong(w * 19 / 100..w * 55 / 100, true) >= 5, "no darker removed word on the left");
    assert!(strong(w * 60 / 100..w * 95 / 100, false) >= 5, "no darker added word on the right");
}

/// The rows of the gutter (left of `x_max`) that hold a pixel `matches`
/// picks, as runs of `(top, bottom)`.
fn gutter_runs(image: &RgbaImage, x_max: u32, matches: impl Fn([u8; 4]) -> bool) -> Vec<(u32, u32)> {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for y in 0..image.height() {
        if (0..x_max).any(|x| matches(image.get_pixel(x, y).0)) {
            match runs.last_mut() {
                Some(run) if run.1 + 1 == y => run.1 = y,
                _ => runs.push((y, y)),
            }
        }
    }
    runs
}

#[test]
fn gutter_marks_changes_against_head() {
    // Lines 4 and 5 added, line 12 (`pub side`) modified, line 21 (`"shape1"`) removed.
    let repo = git_fixture("walkthrough-gutter-repo", |sample| {
        let mut lines: Vec<String> = sample.split('\n').map(String::from).collect();
        assert_eq!(lines[20].trim(), "\"shape1\"", "fixture line to remove not found");
        lines.remove(20);
        lines[11] = "    pub side: f32,".into();
        lines.insert(3, "// added".into());
        lines.insert(3, "// added".into());
        lines.join("\n")
    });
    let out = out_dir("walkthrough-gutter");
    let script = out_dir("walkthrough-gutter-script").with_extension("txt");
    std::fs::write(&script, "wait 1\nshot open\nquit\n").unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .args([repo.join("sample.rs").to_str().unwrap(), "--script", script.to_str().unwrap()])
        .args(["--script-out", out.to_str().unwrap()])
        .output()
        .expect("run codey");
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));

    let image = pane(&image::open(out.join("open.png")).unwrap().to_rgba8());
    let (r, g, b) = (|p: [u8; 4]| p[0] as i32, |p: [u8; 4]| p[1] as i32, |p: [u8; 4]| p[2] as i32);
    // The gutter: line numbers, then the marks. The text starts past 36 px
    // of the file pane.
    let added = gutter_runs(&image, 32, |p| g(p) > r(p) + 60 && g(p) > b(p) + 30);
    let modified = gutter_runs(&image, 32, |p| b(p) > r(p) + 60 && b(p) > g(p));
    let removed = gutter_runs(&image, 32, |p| r(p) > g(p) + 60 && r(p) > b(p) + 60);
    assert_eq!(added.len(), 1, "one added run expected, found {added:?}");
    assert_eq!(modified.len(), 1, "one modified run expected, found {modified:?}");
    assert_eq!(removed.len(), 1, "one removed mark expected, found {removed:?}");
    let height = |(top, bottom): (u32, u32)| bottom - top + 1;
    // Two lines, one line, and a short pill between two lines.
    assert!(height(added[0]) > height(modified[0]) * 3 / 2, "added {added:?} vs modified {modified:?}");
    assert!(height(removed[0]) < height(modified[0]), "removed {removed:?} vs modified {modified:?}");
    assert!(added[0].1 < modified[0].0 && modified[0].1 < removed[0].0, "marks out of order: {added:?} {modified:?} {removed:?}");
}

#[test]
fn deleted_file_shows_its_head_text_as_removed() {
    let repo = git_fixture("walkthrough-deleted-repo", |sample| sample.to_string());
    std::fs::remove_file(repo.join("sample.rs")).unwrap();
    let out = out_dir("walkthrough-deleted");
    let script = out_dir("walkthrough-deleted-script").with_extension("txt");
    std::fs::write(&script, "wait 1\nkey cmd-0\nwait 0.3\nkey o\nwait 1\nshot open\nkey cmd-d\nwait 0.5\nshot diff\nquit\n").unwrap();
    let run = codey(&[repo.to_str().unwrap(), "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    let (open, diff) = (shot("open"), shot("diff"));

    // Listed as changed, with its letter (the name is dimmed, so `tree_rows`
    // doesn't see it).
    assert_eq!(letter_rows(&open).len(), 1, "no letter for the deleted file");
    // Its text is shown with one red mark down every visible line.
    assert!(distinct_colours(&pane(&open)) > 10, "no highlighted text");
    let red = |p: [u8; 4]| p[0] as i32 > p[1] as i32 + 60 && p[0] as i32 > p[2] as i32 + 60;
    let removed = gutter_runs(&pane(&open), 48, red);
    assert_eq!(removed.len(), 1, "one removal mark expected, found {removed:?}");
    assert!(removed[0].1 - removed[0].0 > 500, "the removal mark is short: {removed:?}");
    // The diff pane: removed bands on the HEAD side, nothing on the other.
    let pane = pane(&diff);
    let half = pane.width() / 2;
    let banded = |x: u32| (0..pane.height()).filter(|&y| red_band(pane.get_pixel(x, y).0)).count();
    assert!(banded(half - 40) > 500, "HEAD side not banded: {} rows", banded(half - 40));
    assert_eq!(banded(pane.width() - 40), 0, "the working-tree side has bands");
}

/// The pale red behind a removed line in the diff pane.
fn red_band(p: [u8; 4]) -> bool {
    let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
    r > 200 && r > g + 15 && r > b + 20
}

#[test]
fn window_size_and_tree_width_are_remembered() {
    let state_dir = out_dir("walkthrough-state");
    std::fs::create_dir_all(&state_dir).unwrap();
    let state_file = state_dir.join("state.txt");
    std::fs::write(&state_file, "window dir 100 100 900 600\ntree 400\n").unwrap();
    let out = out_dir("walkthrough-state-shots");
    let script = out_dir("walkthrough-state-script").with_extension("txt");
    std::fs::write(&script, "wait 1\nshot dir\nquit\n").unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .env("CODEY_STATE_DIR", &state_dir)
        .args(["tests/walkthrough/tree", "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()])
        .output()
        .expect("run codey");
    assert!(run.status.success(), "exit {:?}\n{}", run.status, String::from_utf8_lossy(&run.stderr));

    // The window opened at the saved size (at whatever scale it renders).
    let image = image::open(out.join("dir.png")).unwrap().to_rgba8();
    let (w, h) = (image.width(), image.height());
    assert_eq!(w * 600, h * 900, "window is {w}x{h}, not 900x600");
    // The tree ends at the saved width: the first column, below the tabs,
    // where the tree's background stops.
    let y = h / 2;
    let tree = image.get_pixel(10, y).0;
    let edge = (10..w).find(|&x| image.get_pixel(x, y).0 != tree).unwrap();
    let edge = edge as f32 / w as f32 * 900.;
    assert!((edge - 400.).abs() <= 2., "tree ends at {edge} points, not 400");

    // Saved back unchanged, now with the display it was on.
    let saved = std::fs::read_to_string(&state_file).unwrap();
    assert!(saved.starts_with("window dir 100 100 900 600"), "saved: {saved}");
    assert!(saved.contains("\ntree 400\n"), "saved: {saved}");
}

/// The rows of the tree (left of the split) that hold text, as runs of
/// `(top, bottom)`, below the tab bar.
fn tree_rows(image: &RgbaImage) -> Vec<(u32, u32)> {
    let dark = |p: [u8; 4]| (p[0] as u32 + p[1] as u32 + p[2] as u32) < 300;
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for y in 40..image.height() - 30 {
        if (30..220).any(|x| dark(image.get_pixel(x, y).0)) {
            match runs.last_mut() {
                Some(run) if run.1 + 1 == y => run.1 = y,
                _ => runs.push((y, y)),
            }
        }
    }
    runs
}

/// The rows of the tree that hold a change letter (`M`, `U`, ...), right of
/// the names, as runs of `(top, bottom)`.
fn letter_rows(image: &RgbaImage) -> Vec<(u32, u32)> {
    let ink = |p: [u8; 4]| (p[0] as u32 + p[1] as u32 + p[2] as u32) < 450;
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for y in 40..image.height() - 30 {
        if (222..256).any(|x| ink(image.get_pixel(x, y).0)) {
            match runs.last_mut() {
                Some(run) if run.1 + 1 == y => run.1 = y,
                _ => runs.push((y, y)),
            }
        }
    }
    runs
}

#[test]
fn all_list_shows_change_letters_from_launch() {
    let repo = git_fixture("walkthrough-letters-repo", |sample| format!("{sample}// edited\n"));
    std::fs::write(repo.join("untracked.txt"), "new\n").unwrap();
    let out = out_dir("walkthrough-letters");
    let script = out_dir("walkthrough-letters-script").with_extension("txt");
    std::fs::write(&script, "wait 1\nshot all\nquit\n").unwrap();
    let run = codey(&[repo.to_str().unwrap(), "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    let all = image::open(out.join("all.png")).unwrap().to_rgba8();
    // Two files, both changed: a letter level with each name.
    let (names, letters) = (tree_rows(&all), letter_rows(&all));
    assert_eq!(names.len(), 2, "tree rows: {names:?}");
    assert_eq!(letters.len(), 2, "letters: {letters:?}");
    for ((top, bottom), (ltop, lbottom)) in names.iter().zip(&letters) {
        assert!(ltop < bottom && top < lbottom, "letter {ltop}..{lbottom} not level with {top}..{bottom}");
    }
}

/// How far right the status bar's text reaches.
fn status_text_end(image: &RgbaImage) -> u32 {
    let dark = |p: [u8; 4]| (p[0] as u32 + p[1] as u32 + p[2] as u32) < 450;
    let ys = image.height() - 20..image.height() - 8;
    // The branch (`main`) sits at the right end; the text is left of it.
    (0..image.width() - 200).rev().find(|&x| ys.clone().any(|y| dark(image.get_pixel(x, y).0))).unwrap_or(0)
}

#[test]
fn window_follows_changes_on_disk() {
    let repo = out_dir("walkthrough-watch-repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .expect("run git")
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    let lines: Vec<String> = (1..=120).map(|i| format!("line {i}")).collect();
    // A short branch name, so it stays out of the part of the status bar `status_text_end` reads.
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("lines.txt"), lines.join("\n") + "\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base"]);

    let mut edited = lines.clone();
    edited[59] = "line 60 edited".into();
    let edited = edited.join("\\n") + "\\n";
    let out = out_dir("walkthrough-watch");
    let script = out_dir("walkthrough-watch-script").with_extension("txt");
    std::fs::write(
        &script,
        format!(
            "wait 1\nshot before\n\
             write lines.txt {edited}\nwait 0.6\nshot edited\n\
             write added.txt new\nwait 0.6\nshot added\n\
             key cmd-0\nwait 0.3\nshot changed\n\
             write second.txt new\nwait 0.6\nshot changed_live\n\
             remove lines.txt\nwait 0.6\nshot deleted\nquit\n"
        ),
    )
    .unwrap();
    // Script paths are relative to the repository.
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .current_dir(&repo)
        .args(["lines.txt:60", "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()])
        .output()
        .expect("run codey");
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    let (before, edited, added, changed, changed_live, deleted) =
        (shot("before"), shot("edited"), shot("added"), shot("changed"), shot("changed_live"), shot("deleted"));

    // The edit shows where the cursor was, with its change mark.
    assert_eq!(current_line(&before, "before"), current_line(&edited, "edited"), "the cursor's line moved");
    let blue = |p: [u8; 4]| p[2] as i32 > p[0] as i32 + 60 && p[2] > p[1];
    assert!(gutter_runs(&pane(&before), 32, blue).is_empty(), "a change mark before the edit");
    assert_eq!(gutter_runs(&pane(&edited), 32, blue).len(), 1, "no change mark after the edit");
    // A new file joins the All list, and the Changed list while it is shown.
    assert_eq!(tree_rows(&edited).len(), 1, "All list before the new file");
    assert_eq!(tree_rows(&added).len(), 2, "All list after the new file");
    assert_eq!(tree_rows(&changed).len(), 2, "Changed list");
    assert_eq!(tree_rows(&changed_live).len(), 3, "Changed list after another new file");
    // The All list's change letters follow too: none, then the edit's, then the new file's.
    assert!(letter_rows(&before).is_empty(), "a letter before the edit");
    assert_eq!(letter_rows(&edited).len(), 1, "no letter after the edit");
    assert_eq!(letter_rows(&added).len(), 2, "no letter for the new file");
    // Deleted: the text stays, with a note.
    assert_eq!(current_line(&deleted, "deleted"), current_line(&edited, "edited"));
    assert!(status_text_end(&deleted) > status_text_end(&edited) + 50, "no note in the status bar");
}

/// A repository of three files for go to definition, in its own directory
/// `name`, as tests run at once.
fn definition_fixture(name: &str) -> PathBuf {
    let repo = out_dir(name);
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("main.rs"), "fn main() {\n    helper();\n    shared();\n}\n").unwrap();
    std::fs::write(repo.join("lib.rs"), "pub fn helper() {}\n\npub fn shared() {}\n").unwrap();
    std::fs::write(repo.join("other.rs"), "pub fn shared() {}\n").unwrap();
    // Its own repository, so the files are listed (this sits in an ignored directory).
    let ok = Command::new("git").current_dir(&repo).args(["init", "-q"]).status().expect("run git").success();
    assert!(ok, "git init");
    repo
}

#[test]
fn go_to_definition_and_repository_symbols() {
    let repo = definition_fixture("walkthrough-definition-repo");
    let out = out_dir("walkthrough-definition");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/walkthrough/definition.txt");
    let main = repo.join("main.rs");
    let run = codey(&[&format!("{}:2", main.display()), "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    assert!(!results.contains("not handled"), "{results}");

    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    // The tree, whose selection follows the open file.
    let tree = |image: &RgbaImage| image::imageops::crop_imm(image, 0, 0, 260, image.height() - STATUS_BAR_HEIGHT).to_image();
    let panel = |image: &RgbaImage| image::imageops::crop_imm(image, 330, 60, 620, 400).to_image();
    let row = |name: &str| {
        let (top, line_height) = current_line(&shot(name), name);
        row_of(top, line_height)
    };

    let (start, helper) = (shot("start"), shot("helper"));
    assert_eq!(row("start"), 1, "main.rs:2 isn't on its second row");
    assert!(tree(&helper) != tree(&start), "cmd-b didn't open lib.rs");
    assert_eq!(row("helper"), 0, "cmd-b didn't go to `pub fn helper`");
    // Two definitions: a list to pick from, and Enter takes the first.
    assert!(panel(&shot("picker")) != panel(&start), "cmd-b on shared() listed nothing");
    assert!(tree(&shot("shared")) == tree(&helper), "Enter in the list didn't open lib.rs");
    assert_eq!(row("shared"), 2, "Enter in the list didn't go to `pub fn shared`");
    // On a definition, cmd-b says it found no other.
    assert!(panel(&shot("none")) != panel(&shot("shared")), "cmd-b on a definition showed nothing");
    // cmd-shift-r finds helper in lib.rs from a loose query.
    assert!(panel(&shot("repository")) != panel(&shot("none")), "cmd-shift-r listed nothing");
    let jumped = shot("repository_jumped");
    assert!(tree(&jumped) == tree(&helper), "Enter in cmd-shift-r didn't open lib.rs");
    assert_eq!(row("repository_jumped"), 0, "Enter in cmd-shift-r didn't go to `pub fn helper`");
}

#[test]
fn back_and_forward() {
    let repo = definition_fixture("walkthrough-navigate-repo");
    let out = out_dir("walkthrough-navigate");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/walkthrough/navigate.txt");
    let main = repo.join("main.rs");
    let run = codey(&[&format!("{}:2", main.display()), "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    assert!(!results.contains("not handled"), "{results}");

    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    let tree = |image: &RgbaImage| image::imageops::crop_imm(image, 0, 0, 260, image.height() - STATUS_BAR_HEIGHT).to_image();
    let row = |name: &str| {
        let (top, line_height) = current_line(&shot(name), name);
        row_of(top, line_height)
    };
    let (start, helper) = (tree(&shot("start")), tree(&shot("helper")));
    assert!(helper != start, "cmd-b didn't open lib.rs");
    // Back to main.rs, where the cursor was; forward to lib.rs again.
    assert!(tree(&shot("back")) == start, "cmd-[ didn't go back to main.rs");
    assert_eq!(row("back"), 1, "cmd-[ didn't put the cursor back on line 2");
    assert!(tree(&shot("forward")) == helper, "cmd-] didn't go forward to lib.rs");
    assert_eq!(row("forward"), 0, "cmd-] didn't go to `pub fn helper`");
    // A new jump forgets what cmd-[ left, and cmd-[ goes back to where it left from.
    assert_eq!(row("shared"), 2, "the second jump didn't reach `pub fn shared`");
    assert!(shot("no_forward") == shot("shared"), "cmd-] after a new jump went somewhere");
    assert!(tree(&shot("back_again")) == start, "cmd-[ didn't go back to main.rs");
    assert_eq!(row("back_again"), 2, "cmd-[ didn't put the cursor back on line 3");
    // Ctrl+Tab swaps between the last two files, each where it was left.
    assert!(tree(&shot("last_file")) == helper, "ctrl-tab didn't open lib.rs");
    assert_eq!(row("last_file"), 2, "ctrl-tab didn't come back to `pub fn shared`");
    assert!(shot("last_again") == shot("back_again"), "ctrl-tab again didn't come back to main.rs as it was");
}

#[test]
fn line_start_and_end() {
    let dir = out_dir("walkthrough-line-edges-dir");
    std::fs::create_dir_all(&dir).unwrap();
    let long = |n: usize| (0..n).map(|i| char::from(b'a' + (i % 26) as u8)).collect::<String>();
    let file = dir.join("long.txt");
    // Line 3 is longer than line 2.
    std::fs::write(&file, format!("short\n{}\n{}\nend\n", long(300), long(400))).unwrap();
    let out = out_dir("walkthrough-line-edges");
    let script = out_dir("walkthrough-line-edges-script").with_extension("txt");
    std::fs::write(
        &script,
        "wait 1\nkey j\nwait 0.2\nshot line2\nkey $\nwait 0.3\nshot end\nkey j\nwait 0.3\nshot end3\n\
         key k\nkey 0\nwait 0.3\nshot start\nkey j\nkey $\nwait 0.3\nshot end3_direct\nquit\n",
    )
    .unwrap();
    let run = codey(&[file.to_str().unwrap(), "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    assert!(!results.contains("not handled"), "{results}");

    // Long lines hide the current-line band, so compare whole pictures.
    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    // $ goes to the end of line 2, scrolling the view right.
    assert!(shot("end") != shot("line2"), "$ didn't scroll to the end of the line");
    // j after $ goes to the end of the longer line 3, as $ there does.
    assert!(shot("end3") != shot("end"), "j after $ didn't go on to the end of line 3");
    assert!(shot("end3") == shot("end3_direct"), "j after $ isn't where $ on line 3 goes");
    // 0 comes back to the start of line 2, scrolled back.
    assert!(shot("start") == shot("line2"), "0 didn't go back to the start of the line");
}

#[test]
fn back_a_word() {
    let dir = out_dir("walkthrough-word-back-dir");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("words.txt");
    std::fs::write(&file, "one\n\nthree four\n").unwrap();
    let out = out_dir("walkthrough-word-back");
    let script = out_dir("walkthrough-word-back-script").with_extension("txt");
    std::fs::write(
        &script,
        "wait 1\nkey $\nkey b\nshot four\nkey b\nshot three\nkey b\nshot empty\nkey b\nshot one\n\
         key j\nkey j\nkey $\nkey shift-b\nshot big\nquit\n",
    )
    .unwrap();
    let target = format!("{}:3", file.display());
    let run = codey(&[&target, "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    assert!(!results.contains("not handled"), "{results}");

    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    let row = |name: &str| {
        let (top, line_height) = current_line(&shot(name), name);
        row_of(top, line_height)
    };
    // b from the end of "four": its start, then "three", the empty line, "one".
    assert_eq!(row("four"), 2, "b left line 3");
    assert!(shot("three") != shot("four"), "b didn't move back to `three`");
    assert_eq!(row("three"), 2, "b left line 3 before `three`");
    assert_eq!(row("empty"), 1, "b didn't stop at the empty line");
    assert_eq!(row("one"), 0, "b didn't go back to `one`");
    // B is bound too.
    assert_eq!(row("big"), 2, "B left line 3");
}

#[test]
fn star_and_n_step_through_a_word() {
    let dir = out_dir("walkthrough-star-dir");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("words.txt");
    // `foo` as a whole word on lines 2, 5 and 7; lines 3 and 6 hold it inside
    // other words, which `*` passes over. `bar` is only on line 3.
    std::fs::write(&file, "// search\nfoo start\nfoobar\nx\nfoo again\n_foo\nend foo\n").unwrap();
    let out = out_dir("walkthrough-star");
    let script = out_dir("walkthrough-star-script").with_extension("txt");
    std::fs::write(
        &script,
        "wait 1\nshot open\nkey *\nshot star\nkey n\nshot n1\nkey n\nshot wrap\nkey shift-n\nshot back\n\
         key escape\nshot cleared\nkey n\nshot shown\nkey /\nwait 0.3\ntype bar\nkey escape\nwait 0.3\nkey n\nshot find\n\
         key k\nkey k\nkey /\nwait 0.3\ntype again\nkey enter\nwait 0.3\nshot slash\nkey n\nshot slash_n\n\
         key cmd-f\nwait 0.3\ntype start\nkey enter\nwait 0.3\nshot cmd_f\nkey n\nshot cmd_f_n\nquit\n",
    )
    .unwrap();
    let target = format!("{}:2", file.display());
    let run = codey(&[&target, "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    assert!(!results.contains("not handled"), "{results}");

    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    let row = |name: &str| {
        let (top, line_height) = current_line(&shot(name), name);
        row_of(top, line_height)
    };
    assert_eq!(row("open"), 1, "not opened on line 2");
    assert_eq!(row("star"), 4, "* didn't go to the next whole `foo`, on line 5");
    assert_eq!(row("n1"), 6, "n didn't go on to line 7");
    assert_eq!(row("wrap"), 1, "n didn't wrap around to line 2");
    assert_eq!(row("back"), 6, "N didn't wrap back to line 7");
    // Escape hides the matches and n shows them again.
    assert!(shot("cleared") != shot("back"), "Escape didn't hide the matches");
    // n keeps *'s direction: from line 7 it wraps to line 2, matches shown.
    assert_eq!(row("shown"), 1, "n after Escape didn't wrap to line 2");
    assert!(shot("shown") != shot("cleared"), "n after Escape didn't show the matches");
    // After find, n looks for what was typed there.
    assert_eq!(row("find"), 2, "n after find didn't go to `bar` on line 3");
    // `/again` and Enter closes find and puts the cursor on line 5, where n
    // works (and wraps to the same line).
    assert_eq!(row("slash"), 4, "/again Enter didn't go to line 5");
    assert_eq!(row("slash_n"), 4, "n after /again Enter didn't stay on line 5");
    // ⌘F works the same: `start` and Enter goes to line 2 with the editor
    // holding the keys, so n stays there.
    assert_eq!(row("cmd_f"), 1, "⌘F start Enter didn't go to line 2");
    assert_eq!(row("cmd_f_n"), 1, "n after ⌘F start Enter didn't stay on line 2");
}

/// Whether the editor row at `top` (one line high) has gold in it: a search
/// match's fill, in a plain text file where nothing else is coloured.
fn has_gold(image: &RgbaImage, top: u32, height: u32) -> bool {
    (top..top + height).any(|y| {
        (270..image.width()).any(|x| {
            let [r, _, b, _] = image.get_pixel(x, y).0;
            i32::from(r) - i32::from(b) > 30
        })
    })
}

#[test]
fn star_scrolls_sideways_to_a_match_off_screen() {
    let dir = out_dir("walkthrough-star-wide-dir");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("wide.txt");
    // The second `foo` is far down and far right.
    let text = format!("top\nfoo\n{}{} foo\n", "filler\n".repeat(80), "x".repeat(300));
    std::fs::write(&file, text).unwrap();
    let out = out_dir("walkthrough-star-wide");
    let script = out_dir("walkthrough-star-wide-script").with_extension("txt");
    std::fs::write(&script, "wait 1\nkey *\nwait 0.3\nshot far\nkey n\nwait 0.3\nshot near\nquit\n").unwrap();
    let target = format!("{}:2", file.display());
    let run = codey(&[&target, "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()]);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));

    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    let (far, near) = (shot("far"), shot("near"));
    let (top, h) = current_line(&far, "far");
    assert!(has_gold(&far, top, h), "the match at column 301 isn't in view");
    let (top, h) = current_line(&near, "near");
    assert!(has_gold(&near, top, h), "n back to line 2 didn't scroll back to show it");
}

#[test]
fn diff_sides_stay_level_when_markdown_wraps() {
    let repo = out_dir("walkthrough-wrap-repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .expect("run git")
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    let before = "# Title\n\nA short line.\n\nThe end.\n";
    git(&["init", "-q"]);
    std::fs::write(repo.join("doc.md"), before).unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base"]);
    // The changed line wraps to several rows in a half-window pane.
    let long = format!("A short line, {}.", "now with many more words in it ".repeat(8));
    std::fs::write(repo.join("doc.md"), before.replace("A short line.", &long)).unwrap();

    let out = out_dir("walkthrough-wrap");
    let script = out_dir("walkthrough-wrap-script").with_extension("txt");
    std::fs::write(&script, "wait 1.5\nshot open\nquit\n").unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .current_dir(&repo)
        .args(["--diff", "--script", script.to_str().unwrap(), "--script-out", out.to_str().unwrap()])
        .output()
        .expect("run codey");
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));

    let image = image::open(out.join("open.png")).unwrap().to_rgba8();
    let w = image.width();
    // Right of the text: on the left, the removed line's band, then the blank
    // rows padding it; on the right, one taller run for the wrapped line. The
    // wrapped text reaches nearly across its pane, so sample that pane close
    // to its right edge, inside the line's band but clear of the words.
    // The window is 1400 wide: the tree to 260, the HEAD side to about 830,
    // then the working tree.
    let left = inner_bands_at(&image, w * 55 / 100);
    let right = inner_bands_at(&image, w * 985 / 1000);
    let pair = left.windows(2).find(|p| p[1].0 == p[0].0 + p[0].1);
    let Some(&[(top, band), (_, pad)]) = pair else {
        panic!("expected the removed line's band followed by its padding on the left, found {left:?}");
    };
    assert!(pad >= band, "the wrapped line should need at least one more row: {left:?}");
    assert!(
        right.contains(&(top, band + pad)),
        "the wrapped line should span the band and padding exactly; left {left:?}, right {right:?}"
    );

    // A wrap mark at the right end of every row of the wrapped line but its
    // last; none beside the unwrapped line on the left.
    let rows = (band + pad) / band;
    let marked = |x0: u32, x1: u32, row: u32| {
        let y0 = top + row * band;
        (x0..x1).any(|x| (y0..y0 + band).any(|y| image.get_pixel(x, y).0[..3].iter().all(|&c| c < 170)))
    };
    let right_marks: Vec<bool> = (0..rows).map(|r| marked(w - 30, w - 4, r)).collect();
    let mut expected = vec![true; rows as usize - 1];
    expected.push(false);
    assert_eq!(right_marks, expected, "wrap marks on the right, by row");
    assert!(!marked(w * 55 / 100, w * 59 / 100 - 4, 0), "no wrap mark beside the unwrapped line on the left");
}

/// Pixels of the red background `printf '\033[41m…'` paints: ANSI red in
/// the terminal's palette (`ANSI[1]`).
fn red_cells(image: &RgbaImage) -> usize {
    image.pixels().filter(|p| [p[0], p[1], p[2]] == [0xb4, 0x3c, 0x2a]).count()
}

/// Pixels of the terminal's selection highlight (`SELECTION`).
fn selected_cells(image: &RgbaImage) -> usize {
    image.pixels().filter(|p| [p[0], p[1], p[2]] == [0x26, 0x4f, 0x78]).count()
}

/// Pixels of the terminal's black background.
fn black_cells(image: &RgbaImage) -> usize {
    image.pixels().filter(|p| [p[0], p[1], p[2]] == [0, 0, 0]).count()
}

#[test]
fn terminal_tab_runs_a_shell() {
    let out = out_dir("walkthrough-terminal");
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        // A plain shell, so the user's prompt and rc files don't matter.
        .env("SHELL", "/bin/sh")
        .args(["tests/walkthrough/tree", "--script", "tests/walkthrough/terminal.txt", "--script-out", out.to_str().unwrap()])
        .output()
        .expect("run codey");
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    for line in results.lines() {
        assert!(line.contains("-> ok"), "{results}");
    }
    assert!(!results.contains("not handled"), "{results}");

    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    let code = shot("code");
    assert!(pane(&shot("terminal")) != pane(&code), "Ctrl+` didn't show the terminal");
    // Black, in light and dark mode: most of the pane.
    let terminal = pane(&shot("terminal"));
    assert!(black_cells(&terminal) > (terminal.width() * terminal.height()) as usize / 2, "the terminal isn't black");
    let red = red_cells(&pane(&shot("red")));
    assert!(red > 1000 && red_cells(&pane(&shot("terminal"))) == 0, "the shell didn't print the red block ({red} px)");
    // A drag selects (⌘C, which copies it, is handled); a click clears it.
    let selected = selected_cells(&pane(&shot("selected")));
    assert!(selected > 2000 && selected_cells(&pane(&shot("red"))) == 0, "the drag selected nothing ({selected} px)");
    assert!(selected_cells(&pane(&shot("unselected"))) == 0, "a click left the selection");
    // F7 and Ctrl+Tab went to the shell, not to the file's changes or the last file.
    assert!(red_cells(&pane(&shot("keys_stay"))) > 1000, "F7 or Ctrl+Tab left the terminal");
    assert!(shot("back") == shot("code_end"), "Ctrl+` didn't give the file back the keys, as it was");
    assert!(red_cells(&pane(&shot("back"))) == 0, "the terminal still shows over the file");
    assert!(red_cells(&pane(&shot("again"))) > 1000, "⌘T didn't show the terminal with its screen kept");
    assert!(shot("back_cmd_t") == shot("back"), "⌘T in the terminal didn't go back to the file, as it was");
    assert!(shot("restarted") != shot("exited"), "Enter didn't start a new shell");
}

#[test]
fn terminal_links_open_files() {
    let out = out_dir("walkthrough-terminal-links");
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("SHELL", "/bin/sh")
        .args(["tests/walkthrough/tree", "--script", "tests/walkthrough/terminal_links.txt", "--script-out", out.to_str().unwrap()])
        .output()
        .expect("run codey");
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    for line in results.lines() {
        assert!(line.contains("-> ok"), "{results}");
    }

    let shot = |name: &str| pane(&image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8());
    // ⌘ over the link underlines it, and moving off drops the underline.
    assert!(shot("hovered") != shot("printed"), "⌘-hover didn't underline the link");
    assert!(shot("off") == shot("printed"), "the underline stayed after the mouse left the link");
    // ⌘-click shows the Code tab with the file: no longer the black terminal.
    let opened = shot("opened");
    assert!(black_cells(&opened) < (opened.width() * opened.height()) as usize / 10, "⌘-click didn't open the file");
    // A path in plain text is a link too.
    assert!(shot("plain_hovered") != shot("plain_printed"), "⌘-hover didn't underline the plain-text path");
    let opened = shot("plain_opened");
    assert!(black_cells(&opened) < (opened.width() * opened.height()) as usize / 10, "⌘-click didn't open the plain-text path");
    // ⌘-click stays with codey; a plain click goes to the program.
    assert!(shot("cmd_clicked") == shot("mouse_on"), "a ⌘-click was reported to the program");
    assert!(shot("clicked") != shot("mouse_on"), "a plain click wasn't reported, so the ⌘-click check proves nothing");
}

#[test]
fn cmd_g_lists_scripts_and_runs_the_chosen_one() {
    // Outside any repository, so no branch at the right end of the status bar.
    let dir = std::env::temp_dir().join(format!("codey-run-walkthrough-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("notes.txt"), "a file to list\n").unwrap();
    for (name, marker) in [("run.sh", "ran-run"), ("unreal-editor.sh", "ran-editor")] {
        let script = dir.join(name);
        std::fs::write(&script, format!("#!/bin/sh\ntouch {marker}\n")).unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    let out = out_dir("walkthrough-run");
    let commands = out_dir("walkthrough-run-script").with_extension("txt");
    std::fs::write(
        &commands,
        "wait 1\nshot before\n\
         key cmd-g\nwait 0.3\nshot picker\nkey escape\nwait 0.3\nshot closed\n\
         key cmd-g\nwait 0.3\nkey enter\nwait 1\nshot ran_first\n\
         key cmd-g\nwait 0.3\nkey down\nwait 0.3\nshot second_selected\nkey cmd-k\nwait 0.3\nshot back_to_first\nkey cmd-j\nwait 0.3\nshot second_again\nkey enter\nwait 1\nshot ran_second\nquit\n",
    )
    .unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .current_dir(&dir)
        .env("SHELL", "/bin/sh")
        .args([".", "--script", commands.to_str().unwrap(), "--script-out", out.to_str().unwrap()])
        .output()
        .expect("run codey");
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    let (ran_run, ran_editor) = (dir.join("ran-run").exists(), dir.join("ran-editor").exists());
    let _ = std::fs::remove_dir_all(&dir);
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    for line in results.lines() {
        assert!(line.contains("-> ok"), "{results}");
    }
    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    assert!(shot("picker") != shot("before"), "⌘G didn't show the scripts");
    assert!(shot("closed") == shot("before"), "Escape didn't close the scripts");
    assert!(ran_run, "Enter on the first row didn't run run.sh in the window's directory");
    assert!(ran_editor, "↓ then Enter didn't run unreal-editor.sh");
    assert!(shot("second_selected") != shot("picker"), "↓ didn't move the selection");
    // The panel alone: the status bar has changed since the first ⌘G.
    let panel = |name: &str| image::imageops::crop_imm(&shot(name), 300, 50, 680, 90).to_image();
    assert!(panel("back_to_first") == panel("picker"), "⌘K didn't move the selection up");
    assert!(panel("second_again") == panel("second_selected"), "⌘J didn't move the selection down");
    assert!(status_text_end(&shot("ran_first")) != status_text_end(&shot("before")), "the status bar didn't say it ran");
}

#[test]
fn terminal_tab_shows_the_title_and_message() {
    let out = out_dir("walkthrough-terminal-status");
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("SHELL", "/bin/sh")
        .args(["tests/walkthrough/tree", "--script", "tests/walkthrough/terminal_status.txt", "--script-out", out.to_str().unwrap()])
        .output()
        .expect("run codey");
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    for line in results.lines() {
        assert!(line.contains("-> ok"), "{results}");
    }
    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    // The Terminal tab's label, and the status bar's left end.
    // The label, left of the status dot (which turns green on done).
    let tab = |name: &str| image::imageops::crop_imm(&shot(name), 780, 4, 470, 26).to_image();
    // The left end only: the fixture is in this repository, whose branch fills the right end.
    let status = |name: &str| status_text_end(&image::imageops::crop_imm(&shot(name), 0, 0, 600, 800).to_image());
    assert!(tab("reported") != tab("plain"), "the title didn't name the Terminal tab");
    assert!(status("reported") != status("plain"), "the message didn't show in the status bar");
    assert!(status("code") != status("reported"), "the message showed with the Code tab");
    assert!(tab("done") == tab("reported"), "the title went with the report");
    assert_eq!(status("done"), status("reported"), "the message went with done");
}

#[test]
fn images_are_shown_in_place_of_the_editor() {
    // a.png (small, magenta), b.rs, c.png (wider than the pane, cyan).
    // Opening an image leaves the keys in the tree (there is no editor to
    // give them to); opening b.rs gives them to it, so ⌘1 takes them back.
    let dir = std::env::temp_dir().join(format!("codey-images-walkthrough-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let magenta = image::Rgba([255, 0, 255, 255]);
    let cyan = image::Rgba([0, 255, 255, 255]);
    RgbaImage::from_pixel(200, 100, magenta).save(dir.join("a.png")).unwrap();
    std::fs::write(dir.join("b.rs"), "fn main() {}\n").unwrap();
    RgbaImage::from_pixel(3000, 100, cyan).save(dir.join("c.png")).unwrap();
    let out = out_dir("walkthrough-images");
    let commands = out_dir("walkthrough-images-script").with_extension("txt");
    std::fs::write(
        &commands,
        "wait 1\nkey o\nwait 1\nshot small\n\
         key j\nkey o\nwait 1\nshot code\n\
         key cmd-1\nkey j\nkey o\nwait 1\nshot wide\n\
         key k\nkey k\nkey o\nwait 1\nshot small_again\nquit\n",
    )
    .unwrap();
    let run = codey(&[dir.to_str().unwrap(), "--script", commands.to_str().unwrap(), "--script-out", out.to_str().unwrap()]);
    let _ = std::fs::remove_dir_all(&dir);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    for line in results.lines() {
        assert!(line.contains("-> ok"), "{results}");
    }
    assert!(!results.contains("not handled"), "{results}");

    let shot = |name: &str| pane(&image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8());
    // The columns and rows of the pane that hold `colour`.
    let extent = |image: &RgbaImage, colour: image::Rgba<u8>| {
        let (mut xs, mut ys) = (Vec::new(), Vec::new());
        for (x, y, p) in image.enumerate_pixels() {
            if *p == colour {
                xs.push(x);
                ys.push(y);
            }
        }
        let span = |v: &[u32]| v.iter().max().map_or(0, |max| max - v.iter().min().unwrap() + 1);
        (span(&xs), span(&ys))
    };
    // Drawn at its own size, at a scale of 1.
    assert_eq!(extent(&shot("small"), magenta), (200, 100), "a.png wasn't drawn at its size");
    assert_eq!(extent(&shot("code"), magenta), (0, 0), "the image stayed over b.rs");
    assert!(distinct_colours(&shot("code")) > 3, "b.rs wasn't shown after the image");
    // Scaled down to the pane's width, keeping its shape (30:1).
    let (width, height) = extent(&shot("wide"), cyan);
    let pane_width = shot("wide").width();
    assert!(width < pane_width && width > pane_width - 100, "c.png is {width} wide in a {pane_width} pane");
    assert!(height.abs_diff(width / 30) <= 1, "c.png lost its shape: {width}×{height}");
    assert!(shot("small_again") == shot("small"), "a.png looked different the second time");
}

#[test]
fn tab_key_leaves_the_keys_where_they_are() {
    let out = out_dir("walkthrough-tab-key");
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["tests/walkthrough/tree", "--script", "tests/walkthrough/tab_key.txt", "--script-out", out.to_str().unwrap()])
        .output()
        .expect("run codey");
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    // A focused tab draws a ring, so any change to the picture means a tab took the keys.
    assert!(shot("tree_tab") == shot("tree"), "Tab in the tree changed the picture");
    assert!(shot("tree_shift_tab") == shot("tree"), "Shift+Tab in the tree changed the picture");
    assert!(shot("file") != shot("tree"), "o didn't open a file");
    assert!(shot("file_tab") == shot("file"), "Tab in the editor changed the picture");
    assert!(shot("file_shift_tab") == shot("file"), "Shift+Tab in the editor changed the picture");
}

#[test]
fn cmd_j_reveals_the_open_file_in_the_tree() {
    let out = out_dir("walkthrough-reveal");
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["tests/walkthrough/tree", "--script", "tests/walkthrough/reveal.txt", "--script-out", out.to_str().unwrap()])
        .output()
        .expect("run codey");
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    assert!(!results.contains("not handled"), "{results}");
    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    assert!(shot("moved") != shot("opened"), "p then h didn't close docs");
    // docs opens again and guide.md is selected, with the tree focused as after ⌘1.
    assert!(shot("revealed") == shot("opened"), "⌘J didn't select the open file");
    assert!(shot("after_k") != shot("revealed"), "⌘J didn't give the tree the keys");
}

#[test]
fn tree_half_page_keys_scroll_the_list() {
    // 100 files, more than the tree shows. ⌃D and ⌃U scroll it by half the
    // rows it shows and move the selection with it, stopping at either end.
    let dir = std::env::temp_dir().join(format!("codey-half-page-walkthrough-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for i in 1..=100 {
        std::fs::write(dir.join(format!("f{i:03}.rs")), format!("// {i}\n")).unwrap();
    }
    let out = out_dir("walkthrough-half-page");
    let commands = out_dir("walkthrough-half-page-script").with_extension("txt");
    std::fs::write(
        &commands,
        "wait 1\nshot start\nkey ctrl-d\nshot down\nkey ctrl-d\nshot down2\nkey ctrl-u\nshot up\n\
         key shift-g\nshot last\nkey ctrl-d\nshot last_down\nkey g\nkey g\nkey ctrl-u\nshot first_up\nquit\n",
    )
    .unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_codey"))
        .arg(&dir)
        .args(["--script", commands.to_str().unwrap(), "--script-out", out.to_str().unwrap()])
        .output()
        .expect("run codey");
    let _ = std::fs::remove_dir_all(&dir);
    let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
    assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    assert!(!results.contains("not handled"), "{results}");
    let shot = |name: &str| image::open(out.join(format!("{name}.png"))).unwrap().to_rgba8();
    assert!(shot("down") != shot("start"), "⌃D didn't scroll the tree");
    assert!(shot("down2") != shot("down"), "⌃D again didn't scroll further");
    assert!(shot("up") == shot("down"), "⌃U didn't come back to where ⌃D left");
    assert!(shot("last_down") == shot("last"), "⌃D at the last row moved something");
    assert!(shot("first_up") == shot("start"), "⌃U at the first row moved something");
}

/// In the diff pane n / N step through the changes as F7 / Shift+F7 do, until
/// a search shows its matches; Escape hides them and n steps changes again.
#[test]
fn n_steps_through_diff_changes_unless_searching() {
    let repo = out_dir("walkthrough-diff-n-repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .expect("run git")
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    let text = |changed: &[usize]| -> String {
        (1..=150).map(|i| format!("line {i} {}\n", if changed.contains(&i) { "CHANGED" } else { "alpha" })).collect()
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("a.txt"), text(&[])).unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base"]);
    std::fs::write(repo.join("a.txt"), text(&[30, 80, 130])).unwrap();

    let run = |name: &str, script: &str| -> PathBuf {
        let out = out_dir(&format!("walkthrough-diff-n-{name}"));
        let path = out_dir(&format!("walkthrough-diff-n-{name}-script")).with_extension("txt");
        std::fs::write(&path, script).unwrap();
        let run = Command::new(env!("CARGO_BIN_EXE_codey"))
            .current_dir(&repo)
            .args(["a.txt", "--diff", "--script", path.to_str().unwrap(), "--script-out", out.to_str().unwrap()])
            .output()
            .expect("run codey");
        let results = std::fs::read_to_string(out.join("result.txt")).unwrap_or_default();
        assert!(run.status.success(), "exit {:?}\n{results}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
        out
    };
    // The click draws a frame after the background highlighting.
    let start = "wait 1.2\nclick 900 400\nwait 0.3\nshot start\n";
    let f7 = run("f7", &format!("{start}key f7\nshot one\nkey f7\nshot two\nkey shift-f7\nshot back\nquit\n"));
    let n = run(
        "n",
        &format!(
            "{start}key n\nshot one\nkey n\nshot two\nkey shift-n\nshot back\n\
             # w onto `80`, the only one: n stays on it instead of going to line 130.\n\
             key w\nkey *\nshot star\nkey n\nshot again\nkey escape\nkey n\nshot after\nquit\n"
        ),
    );
    let shot = |dir: &Path, name: &str| image::open(dir.join(format!("{name}.png"))).unwrap().to_rgba8();
    for name in ["one", "two", "back"] {
        assert!(shot(&n, name) == shot(&f7, name), "n differs from F7 at {name}");
    }
    assert!(shot(&n, "one") != shot(&n, "start"), "n didn't move");
    assert!(shot(&n, "two") != shot(&n, "one"), "n didn't move again");
    assert!(shot(&n, "again") == shot(&n, "star"), "n left the only match");
    assert!(shot(&n, "after") == shot(&n, "two"), "n after Escape didn't step to the next change");
}
