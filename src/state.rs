//! What codey remembers between runs: each kind of window's frame and the
//! directory tree's width. No GPUI dependency.
//!
//! A small text file, one setting per line:
//!
//! ```text
//! window dir 120 80 1280 800 display=37D8832A-2D66-02CA-B9F7-8F30A301B230
//! window file 200 100 1000 720 maximized
//! tree 300
//! ```
//!
//! Anything unreadable is ignored, line by line, so a damaged file costs at
//! most the settings on its bad lines.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// Environment variable naming the directory that holds the state file,
/// in place of the platform's (for tests).
pub const DIR_VAR: &str = "CODEY_STATE_DIR";

const FILE_NAME: &str = "state.txt";

/// The window's minimum size; a smaller saved frame is not used.
pub const MIN_WIDTH: f32 = 400.;
pub const MIN_HEIGHT: f32 = 300.;

/// The tree's width range, in px.
pub const TREE_MIN: f32 = 140.;
pub const TREE_MAX: f32 = 600.;

/// How much of a window's top edge must be on a display for its saved
/// frame to be used: enough of the title bar to grab it.
const VISIBLE_WIDTH: f32 = 100.;
const VISIBLE_HEIGHT: f32 = 20.;

/// Where a window was: its top-left corner in points from its display's top
/// left, the size of its content (without the title bar), the display (by a
/// UUID that lasts across restarts; `None` is the main display), and whether
/// it was maximized. A maximized window's frame is the one it returns to.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub display: Option<String>,
    pub maximized: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// By kind of window: `dir`, `diff` (and `file`, from older versions).
    pub windows: BTreeMap<String, Frame>,
    pub tree_width: Option<f32>,
}

/// Where the state lives: `$CODEY_STATE_DIR/state.txt`, else
/// `~/Library/Application Support/codey/state.txt` on macOS and
/// `$XDG_STATE_HOME/codey/state.txt` (default `~/.local/state`) elsewhere.
pub fn path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(DIR_VAR) {
        return Some(PathBuf::from(dir).join(FILE_NAME));
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let dir = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/state"))
    };
    Some(dir.join("codey").join(FILE_NAME))
}

/// Read the state at `path`; empty if there is none or it can't be read.
pub fn load(path: &Path) -> State {
    std::fs::read_to_string(path).map(|text| parse(&text)).unwrap_or_default()
}

pub fn parse(text: &str) -> State {
    let mut state = State::default();
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["window", kind, frame @ ..] => {
                if let Some(frame) = parse_frame(frame) {
                    state.windows.insert(kind.to_string(), frame);
                }
            }
            ["tree", w] => {
                if let Some(w) = w.parse::<f32>().ok().filter(|w| w.is_finite()) {
                    state.tree_width = Some(w.clamp(TREE_MIN, TREE_MAX));
                }
            }
            _ => {}
        }
    }
    state
}

/// `x y width height [display=ID] [maximized]`.
fn parse_frame(words: &[&str]) -> Option<Frame> {
    let [x, y, w, h, rest @ ..] = words else { return None };
    let (mut maximized, mut display) = (false, None);
    for word in rest {
        match (*word, word.strip_prefix("display=")) {
            ("maximized", _) => maximized = true,
            (_, Some(id)) if !id.is_empty() => display = Some(id.to_string()),
            _ => return None,
        }
    }
    let number = |s: &str| s.parse::<f32>().ok().filter(|v| v.is_finite());
    Some(Frame { x: number(x)?, y: number(y)?, width: number(w)?, height: number(h)?, display, maximized })
}

fn format_frame(f: &Frame) -> String {
    let mut out = format!("{} {} {} {}", f.x.round(), f.y.round(), f.width.round(), f.height.round());
    // A display id is one word; anything else isn't written.
    if let Some(id) = f.display.as_deref().filter(|id| !id.is_empty() && !id.contains(char::is_whitespace)) {
        out.push_str(&format!(" display={id}"));
    }
    if f.maximized {
        out.push_str(" maximized");
    }
    out
}

pub fn format(state: &State) -> String {
    let mut out = String::new();
    for (kind, f) in &state.windows {
        out.push_str(&format!("window {kind} {}\n", format_frame(f)));
    }
    if let Some(w) = state.tree_width {
        out.push_str(&format!("tree {}\n", w.round()));
    }
    out
}

/// Record `frame` for `kind` (and the tree's width, if given) in the file
/// at `path`, keeping what other windows saved there.
pub fn save(path: &Path, kind: &str, frame: Frame, tree_width: Option<f32>) -> io::Result<()> {
    let mut state = load(path);
    state.windows.insert(kind.to_string(), frame);
    if let Some(w) = tree_width {
        state.tree_width = Some(w.clamp(TREE_MIN, TREE_MAX));
    }
    write(path, &format(&state))
}

/// Write `text` beside `path` and rename it into place, so a reader never
/// sees half a file.
fn write(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// A window the app had open, to open again at its next launch: the folder
/// it lists (canonical), the file it shows (relative, `/` separators) with
/// the cursor's 1-based line, whether the diff pane was on, and its frame.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenWindow {
    pub dir: PathBuf,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub diff: bool,
    pub frame: Option<Frame>,
}

const SESSION_FILE: &str = "session.txt";

/// The open windows' file, beside the state file.
pub fn session_path(state_path: &Path) -> PathBuf {
    state_path.with_file_name(SESSION_FILE)
}

/// One window a line, its fields separated by tabs (paths may hold spaces):
/// `dir`, `file` (empty for none), `line` (empty for none), `diff` or
/// empty, and the frame as in the state file (empty for none). A line that
/// can't be read is skipped.
pub fn parse_session(text: &str) -> Vec<OpenWindow> {
    text.lines()
        .filter_map(|line| {
            let [dir, file, number, diff, frame] = line.split('\t').collect::<Vec<_>>()[..] else { return None };
            if dir.is_empty() || !matches!(diff, "" | "diff") {
                return None;
            }
            let line = if number.is_empty() { None } else { Some(number.parse().ok()?) };
            let words: Vec<&str> = frame.split_whitespace().collect();
            let frame = if words.is_empty() { None } else { Some(parse_frame(&words)?) };
            let file = (!file.is_empty()).then(|| file.to_string());
            Some(OpenWindow { dir: PathBuf::from(dir), file, line, diff: diff == "diff", frame })
        })
        .collect()
}

/// The windows as `parse_session` reads them. A window whose paths hold a
/// tab or a line break (or aren't UTF-8) is left out.
pub fn format_session(windows: &[OpenWindow]) -> String {
    let mut out = String::new();
    for w in windows {
        let Some(dir) = w.dir.to_str() else { continue };
        let file = w.file.as_deref().unwrap_or("");
        if [dir, file].iter().any(|s| s.contains(['\t', '\n', '\r'])) {
            continue;
        }
        let line = w.line.map(|l| l.to_string()).unwrap_or_default();
        let diff = if w.diff { "diff" } else { "" };
        let frame = w.frame.as_ref().map(format_frame).unwrap_or_default();
        out.push_str(&format!("{dir}\t{file}\t{line}\t{diff}\t{frame}\n"));
    }
    out
}

/// The windows open at the last quit; none if there is no file.
pub fn load_session(path: &Path) -> Vec<OpenWindow> {
    std::fs::read_to_string(path).map(|text| parse_session(&text)).unwrap_or_default()
}

/// Replace the list of open windows.
pub fn save_session(path: &Path, windows: &[OpenWindow]) -> io::Result<()> {
    write(path, &format_session(windows))
}

/// Whether `frame` can be used on its display, which is `width` × `height`
/// points: at least the minimum size, and enough of its top edge on the
/// display to grab the title bar.
pub fn fits(frame: &Frame, width: f32, height: f32) -> bool {
    let shown = (frame.x + frame.width).min(width) - frame.x.max(0.);
    frame.width >= MIN_WIDTH
        && frame.height >= MIN_HEIGHT
        && frame.y >= 0.
        && frame.y + VISIBLE_HEIGHT <= height
        && shown >= VISIBLE_WIDTH
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(x: f32, y: f32, width: f32, height: f32) -> Frame {
        Frame { x, y, width, height, display: None, maximized: false }
    }

    #[test]
    fn session_round_trips() {
        let windows = vec![
            OpenWindow {
                dir: "/Users/me/My Project".into(),
                file: Some("docs/read me.md".into()),
                line: Some(42),
                diff: true,
                frame: Some(Frame { display: Some("AB-12".into()), ..frame(10., 20., 1400., 800.) }),
            },
            OpenWindow { dir: "/tmp/other".into(), file: None, line: None, diff: false, frame: None },
        ];
        let text = format_session(&windows);
        assert_eq!(text, "/Users/me/My Project\tdocs/read me.md\t42\tdiff\t10 20 1400 800 display=AB-12\n/tmp/other\t\t\t\t\n");
        assert_eq!(parse_session(&text), windows);
    }

    #[test]
    fn session_skips_bad_lines_and_paths() {
        let text = "/a\tf.rs\tx\t\t\n/b\t\t\tmaybe\t\n\t\t\t\t\n/c\t\t\t\t1 2\n/d\n/ok\t\t\t\t\n";
        assert_eq!(parse_session(text).iter().map(|w| w.dir.clone()).collect::<Vec<_>>(), vec![PathBuf::from("/ok")]);
        let tabbed = OpenWindow { dir: "/a\tb".into(), file: None, line: None, diff: false, frame: None };
        assert_eq!(format_session(&[tabbed]), "");
    }

    #[test]
    fn session_is_replaced_and_lives_beside_the_state() {
        let dir = std::env::temp_dir().join(format!("codey-session-{}", std::process::id()));
        let path = session_path(&dir.join("state.txt"));
        assert_eq!(path, dir.join("session.txt"));
        let one = OpenWindow { dir: "/one".into(), file: None, line: None, diff: false, frame: None };
        save_session(&path, &[one.clone(), one.clone()]).unwrap();
        save_session(&path, std::slice::from_ref(&one)).unwrap();
        assert_eq!(load_session(&path), vec![one]);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load_session(&path).is_empty());
    }

    #[test]
    fn round_trips() {
        let mut state = State::default();
        state.windows.insert("dir".into(), frame(120., 80., 1280., 800.));
        state.windows.insert("file".into(), Frame { maximized: true, display: Some("AB-12".into()), ..frame(20., 40., 1000., 720.) });
        state.tree_width = Some(312.);
        let text = format(&state);
        assert_eq!(text, "window dir 120 80 1280 800\nwindow file 20 40 1000 720 display=AB-12 maximized\ntree 312\n");
        assert_eq!(parse(&text), state);
    }

    #[test]
    fn bad_lines_are_skipped() {
        let state = parse("garbage\nwindow dir 1 2 three 4\nwindow file 1 2 3 4 huge\nwindow x 1 2 3 4 display=\nwindow diff 1 2 3 4\ntree NaN\ntree wide\n");
        assert_eq!(state.windows.len(), 1);
        assert_eq!(state.windows["diff"], frame(1., 2., 3., 4.));
        assert_eq!(state.tree_width, None);
        assert_eq!(parse(""), State::default());
    }

    #[test]
    fn tree_width_is_clamped() {
        assert_eq!(parse("tree 20").tree_width, Some(TREE_MIN));
        assert_eq!(parse("tree 9000").tree_width, Some(TREE_MAX));
    }

    #[test]
    fn frames_must_fit_their_display() {
        let (w, h) = (1512., 982.);
        assert!(fits(&frame(100., 50., 1000., 720.), w, h));
        // Hanging off the left or right, with enough of the title bar showing.
        assert!(fits(&frame(-800., 50., 1000., 720.), w, h));
        assert!(fits(&frame(1400., 50., 1000., 720.), w, h));
        // Title bar above the top of the screen, below the bottom, or only a sliver showing.
        assert!(!fits(&frame(100., -30., 1000., 720.), w, h));
        assert!(!fits(&frame(100., 970., 1000., 720.), w, h));
        assert!(!fits(&frame(1450., 50., 1000., 720.), w, h));
        assert!(!fits(&frame(-950., 50., 1000., 720.), w, h));
        // Too small.
        assert!(!fits(&frame(100., 50., 200., 720.), w, h));
    }

    #[test]
    fn save_merges_with_what_is_there() {
        let dir = std::env::temp_dir().join(format!("codey-state-{}", std::process::id()));
        let path = dir.join("nested").join(FILE_NAME);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load(&path), State::default());
        save(&path, "dir", frame(1., 2., 1300., 800.), Some(250.)).unwrap();
        save(&path, "file", frame(5., 6., 900., 700.), None).unwrap();
        let state = load(&path);
        assert_eq!(state.windows["dir"], frame(1., 2., 1300., 800.));
        assert_eq!(state.windows["file"], frame(5., 6., 900., 700.));
        assert_eq!(state.tree_width, Some(250.));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
