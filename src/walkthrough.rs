//! Dev-only script runner: feeds keystrokes to the window and saves
//! screenshots, so the UI can be checked from a shell. Compiled only with
//! `--features walkthrough`.
//!
//! One command per line; `#` comments and blank lines are ignored:
//!
//! ```text
//! wait <seconds>
//! key <keystroke>     # GPUI syntax, e.g. `cmd-f`, `pagedown`, `shift-down`
//! type <text>         # one keystroke per character, e.g. into a search field (no `#`)
//! click <x> <y>       # left click, in window points from the top left
//! cmd-click <x> <y>   # the same with ⌘ (Ctrl elsewhere) held
//! cmd-move <x> <y>    # the mouse moved there with ⌘ (Ctrl elsewhere) held, no button
//! drag <x1> <y1> <x2> <y2>  # left button down at the first point, moved to the second, up
//! shot <name>         # writes <out>/<name>.png
//! write <path> <text> # replaces a file on disk (`\n` is a newline), for the watcher
//! remove <path>       # deletes a file on disk
//! quit
//! ```
//!
//! The process exits when the script ends: 0 if every command succeeded, 1 otherwise.
//! `<out>/result.txt` gets one line per command. The window stays hidden unless
//! `CODEY_WALKTHROUGH_SHOW` is set.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// Not a glob: with test-support on, GPUI exports a `test` macro that would shadow `#[test]`.
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, point, px,
};

/// Most frames `shot` draws while waiting for the window to settle.
const MAX_FRAMES: usize = 40;

#[derive(Debug, Clone, PartialEq)]
enum Command {
    Wait(Duration),
    Key(Keystroke),
    Type(Vec<Keystroke>),
    /// A left click; true with ⌘ (Ctrl elsewhere) held.
    Click(f32, f32, bool),
    /// The mouse moved with ⌘ (Ctrl elsewhere) held and no button down.
    CmdMove(f32, f32),
    Drag(f32, f32, f32, f32),
    Shot(String),
    Write(PathBuf, String),
    Remove(PathBuf),
    Quit,
}

pub struct Script {
    /// Each command with its source line, for the result file.
    commands: Vec<(String, Command)>,
    out_dir: PathBuf,
}

impl Script {
    /// Read and parse `path`. Any bad line is an error, so a typo is reported
    /// before the window opens.
    pub fn load(path: &Path, out_dir: PathBuf) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let commands = parse(&text)?;
        std::fs::create_dir_all(&out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
        Ok(Self { commands, out_dir })
    }
}

fn parse(text: &str) -> Result<Vec<(String, Command)>, String> {
    let mut commands = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let command = parse_line(line).map_err(|e| format!("line {}: {e}", index + 1))?;
        commands.push((line.to_string(), command));
    }
    Ok(commands)
}

fn parse_line(line: &str) -> Result<Command, String> {
    let (verb, arg) = match line.split_once(char::is_whitespace) {
        Some((verb, arg)) => (verb, arg.trim()),
        None => (line, ""),
    };
    let name = verb.to_ascii_lowercase();
    match name.as_str() {
        "wait" => {
            let seconds: f64 = arg.parse().map_err(|_| format!("wait needs seconds, got '{arg}'"))?;
            if !seconds.is_finite() || seconds < 0.0 {
                return Err(format!("wait needs a non-negative number, got '{arg}'"));
            }
            Ok(Command::Wait(Duration::from_secs_f64(seconds)))
        }
        "key" => {
            // `Keystroke::parse` wants a 'static str; a script is read once per process.
            let source: &'static str = Box::leak(arg.to_string().into_boxed_str());
            Keystroke::parse(source).map(Command::Key).map_err(|e| e.to_string())
        }
        "type" if arg.is_empty() => Err("type needs text".into()),
        "type" => Ok(Command::Type(arg.chars().map(typed).collect())),
        "click" | "cmd-click" | "cmd-move" => {
            let coords: Vec<f32> = arg.split_whitespace().filter_map(|v| v.parse().ok()).collect();
            match coords[..] {
                [x, y] if arg.split_whitespace().count() == 2 && x >= 0.0 && y >= 0.0 => Ok(match name.as_str() {
                    "cmd-move" => Command::CmdMove(x, y),
                    name => Command::Click(x, y, name == "cmd-click"),
                }),
                _ => Err(format!("{name} needs x and y, got '{arg}'")),
            }
        }
        "drag" => {
            let coords: Vec<f32> = arg.split_whitespace().filter_map(|v| v.parse().ok()).collect();
            match coords[..] {
                [x1, y1, x2, y2] if arg.split_whitespace().count() == 4 && coords.iter().all(|&v| v >= 0.0) => {
                    Ok(Command::Drag(x1, y1, x2, y2))
                }
                _ => Err(format!("drag needs x1 y1 x2 y2, got '{arg}'")),
            }
        }
        "shot" => {
            let plain = !arg.is_empty() && arg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if !plain {
                return Err(format!("shot needs a name of letters, digits, '_' or '-', got '{arg}'"));
            }
            Ok(Command::Shot(arg.to_string()))
        }
        "write" => match arg.split_once(char::is_whitespace) {
            Some((path, text)) => Ok(Command::Write(path.into(), text.trim_start().replace("\\n", "\n"))),
            None => Err(format!("write needs a path and text, got '{arg}'")),
        },
        "remove" if !arg.is_empty() && !arg.contains(char::is_whitespace) => Ok(Command::Remove(arg.into())),
        "remove" => Err(format!("remove needs one path, got '{arg}'")),
        "quit" if arg.is_empty() => Ok(Command::Quit),
        _ => Err(format!("unknown command '{line}'")),
    }
}

/// Run `script` against `window`, then exit the process.
pub fn start(script: Script, window: AnyWindowHandle, cx: &mut App) {
    cx.spawn(async move |cx| {
        let started = Instant::now();
        let result_path = script.out_dir.join("result.txt");
        let mut results = String::new();
        let mut failed = false;

        for (line, command) in &script.commands {
            let outcome = run(command, &script.out_dir, window, cx).await;
            let elapsed = started.elapsed().as_secs_f32();
            match &outcome {
                Ok(detail) if detail.is_empty() => writeln!(results, "[{elapsed:.1}] {line} -> ok"),
                Ok(detail) => writeln!(results, "[{elapsed:.1}] {line} -> ok {detail}"),
                Err(reason) => writeln!(results, "[{elapsed:.1}] {line} -> failed: {reason}"),
            }
            .ok();
            failed |= outcome.is_err();
            // Rewritten after every command so a crash still leaves the lines up to it.
            if let Err(err) = std::fs::write(&result_path, &results) {
                eprintln!("codey: {}: {err}", result_path.display());
                failed = true;
            }
            if *command == Command::Quit {
                break;
            }
        }
        // Exiting here skips the app's quit handlers, which save the window.
        cx.update(crate::viewer::save_memory);
        std::process::exit(if failed { 1 } else { 0 });
    })
    .detach();
}

/// The keystroke that types `c`.
fn typed(c: char) -> Keystroke {
    let key = match c {
        ' ' => "space".to_string(),
        c => c.to_lowercase().collect(),
    };
    let modifiers = Modifiers { shift: c.is_uppercase(), ..Modifiers::default() };
    Keystroke { modifiers, key, key_char: Some(c.to_string()) }
}

async fn run(command: &Command, out_dir: &Path, window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<String, String> {
    match command {
        Command::Wait(duration) => {
            cx.background_executor().timer(*duration).await;
            Ok(String::new())
        }
        Command::Key(keystroke) => {
            let keystroke = keystroke.clone();
            let handled = cx
                .update_window(window, |_, window, cx| window.dispatch_keystroke(keystroke, cx))
                .map_err(|e| e.to_string())?;
            Ok(if handled { String::new() } else { "(not handled)".to_string() })
        }
        Command::Type(keystrokes) => {
            let mut unhandled = 0;
            for keystroke in keystrokes {
                let keystroke = keystroke.clone();
                let handled = cx
                    .update_window(window, |_, window, cx| window.dispatch_keystroke(keystroke, cx))
                    .map_err(|e| e.to_string())?;
                unhandled += usize::from(!handled);
            }
            Ok(if unhandled == 0 { String::new() } else { format!("({unhandled} not handled)") })
        }
        Command::CmdMove(x, y) => {
            draw_frames(window, cx).await?;
            let event = MouseMoveEvent { position: point(px(*x), px(*y)), pressed_button: None, modifiers: secondary() };
            cx.update_window(window, |_, window, cx| window.dispatch_event(PlatformInput::MouseMove(event), cx))
                .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        Command::Click(x, y, cmd) => {
            // Hit testing uses the last drawn frame, so draw what earlier commands changed.
            draw_frames(window, cx).await?;
            let position = point(px(*x), px(*y));
            let modifiers = if *cmd { secondary() } else { Modifiers::default() };
            let button = MouseButton::Left;
            cx.update_window(window, |_, window, cx| {
                let events = [
                    PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers }),
                    PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position,
                        modifiers,
                        click_count: 1,
                        first_mouse: false,
                    }),
                    PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 }),
                ];
                for event in events {
                    window.dispatch_event(event, cx);
                }
            })
            .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        Command::Drag(x1, y1, x2, y2) => {
            draw_frames(window, cx).await?;
            let (from, to) = (point(px(*x1), px(*y1)), point(px(*x2), px(*y2)));
            let modifiers = Modifiers::default();
            let button = MouseButton::Left;
            // Ten steps between, as a hand would move.
            let mut events = vec![
                PlatformInput::MouseMove(MouseMoveEvent { position: from, pressed_button: None, modifiers }),
                PlatformInput::MouseDown(MouseDownEvent { button, position: from, modifiers, click_count: 1, first_mouse: false }),
            ];
            for i in 1..=10 {
                let t = i as f32 / 10.0;
                let position = point(px(x1 + (x2 - x1) * t), px(y1 + (y2 - y1) * t));
                events.push(PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: Some(button), modifiers }));
            }
            events.push(PlatformInput::MouseUp(MouseUpEvent { button, position: to, modifiers, click_count: 1 }));
            cx.update_window(window, |_, window, cx| {
                for event in events {
                    window.dispatch_event(event, cx);
                }
            })
            .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        Command::Shot(name) => {
            draw_frames(window, cx).await?;
            let (image, viewport) = cx
                .update_window(window, |_, window, _| (window.render_to_image(), window.viewport_size()))
                .map_err(|e| e.to_string())?;
            let mut image = image.map_err(|e| e.to_string())?;
            // The scene is drawn at 1x (see `draw_frames`), but the image is the
            // size of the window's drawable, which is 2x on a Retina display.
            // The frame fills its top left corner.
            let (width, height) = (f32::from(viewport.width).round() as u32, f32::from(viewport.height).round() as u32);
            if image.width() > width || image.height() > height {
                image = image::imageops::crop_imm(&image, 0, 0, width.min(image.width()), height.min(image.height()))
                    .to_image();
            }
            let path = out_dir.join(format!("{name}.png"));
            image.save(&path).map_err(|e| e.to_string())?;
            Ok(path.display().to_string())
        }
        Command::Write(path, text) => std::fs::write(path, text).map(|_| String::new()).map_err(|e| e.to_string()),
        Command::Remove(path) => std::fs::remove_file(path).map(|_| String::new()).map_err(|e| e.to_string()),
        Command::Quit => Ok(String::new()),
    }
}

/// Draw frames until the window settles, so a screenshot shows the effect of
/// the commands before it. The runner drives the frames itself because macOS
/// stops delivering them to a window that is hidden or covered, which is the
/// usual case when an agent launches the app.
///
/// Every frame is drawn at a scale of 1, whatever the display's, so a
/// screenshot's pixels are window points: tests can hard-code positions, and
/// `click` coordinates match the screenshots.
async fn draw_frames(window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<(), String> {
    for frame in 0..MAX_FRAMES {
        // One update per frame, so effects queued by a frame run before the next.
        let callbacks = cx
            .update_window(window, |_, window, cx| {
                // Set again each frame: a bounds change resets it to the display's.
                if window.scale_factor() != 1.0 {
                    window.set_scale_factor(1.0);
                }
                let callbacks = window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
                callbacks
            })
            .map_err(|e| e.to_string())?;
        // Layout from one frame can change the next (the editor learns its line
        // height on the first), so always draw at least twice.
        if callbacks == 0 && frame >= 1 {
            break;
        }
    }
    Ok(())
}

/// ⌘ on macOS, Ctrl elsewhere, as GPUI's `Modifiers::secondary` reads it.
fn secondary() -> Modifiers {
    if cfg!(target_os = "macos") { Modifiers { platform: true, ..Modifiers::default() } } else { Modifiers { control: true, ..Modifiers::default() } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_command() {
        let script = "# comment\n\nwait 0.5\nKEY cmd-f  # trailing\nclick 40 12.5\ncmd-click 1 2\ncmd-move 3 4\ndrag 1 2 3.5 4\nshot find_open\nwrite a/b.rs x\\ny\nremove a/b.rs\nquit\n";
        let commands: Vec<Command> = parse(script).unwrap().into_iter().map(|(_, c)| c).collect();
        assert_eq!(
            commands,
            vec![
                Command::Wait(Duration::from_millis(500)),
                Command::Key(Keystroke::parse("cmd-f").unwrap()),
                Command::Click(40.0, 12.5, false),
                Command::Click(1.0, 2.0, true),
                Command::CmdMove(3.0, 4.0),
                Command::Drag(1.0, 2.0, 3.5, 4.0),
                Command::Shot("find_open".into()),
                Command::Write("a/b.rs".into(), "x\ny".into()),
                Command::Remove("a/b.rs".into()),
                Command::Quit,
            ]
        );
    }

    #[test]
    fn bad_lines_name_their_line_number() {
        assert!(parse("wait 1\nfrobnicate\n").unwrap_err().starts_with("line 2:"));
        assert!(parse("wait soon").is_err());
        assert!(parse("wait -1").is_err());
        assert!(parse("shot ../escape").is_err());
        assert!(parse("shot").is_err());
        assert!(parse("click 10").is_err());
        assert!(parse("click 10 x").is_err());
        assert!(parse("click 10 20 30").is_err());
        assert!(parse("drag 1 2 3").is_err());
        assert!(parse("drag 1 2 3 x").is_err());
        assert!(parse("quit now").is_err());
        assert!(parse("type").is_err());
        assert!(parse("write a.rs").is_err());
        assert!(parse("remove").is_err());
        assert!(parse("remove a b").is_err());
    }

    #[test]
    fn type_is_one_keystroke_per_character() {
        let commands: Vec<Command> = parse("type aB c\n").unwrap().into_iter().map(|(_, c)| c).collect();
        let [Command::Type(keys)] = &commands[..] else { panic!("{commands:?}") };
        let keys: Vec<(String, bool, Option<String>)> =
            keys.iter().map(|k| (k.key.clone(), k.modifiers.shift, k.key_char.clone())).collect();
        let key = |k: &str, shift, c: &str| (k.to_string(), shift, Some(c.to_string()));
        assert_eq!(keys, [key("a", false, "a"), key("b", true, "B"), key("space", false, " "), key("c", false, "c")]);
    }
}
