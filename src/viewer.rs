//! Everything that touches GPUI, apart from quick open and the walkthrough
//! runner. In file order:
//!
//! - the app: `run`, the registry of open windows, saving window frames and
//!   the session, menus and key bindings;
//! - what the editors share: `new_editor`, change marks and F7, vi scrolling
//!   and word motions, fonts and theme, the block cursor and the canvases
//!   painted over an editor;
//! - `FilePane`: one file in a read-only editor, or its diff in its place;
//! - `DiffPane`: old and new side by side, padded level and scrolled together;
//! - `DirView`: a window's root view, the file tree beside a `FilePane`, with
//!   the status bar, quick open, go to definition, history and the watcher.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;

use gpui_kit::component::{
    ActiveTheme, Theme,
    input::{
        GutterStyle,
        Editor, EditorState, GutterColumn, GutterDecoration, GutterDecorationCollection, LineDecoration, LineDecorationCollection, LineDecorationProvider, MoveLeft,
        MoveRight, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle, OverviewRulerDecoration, OverviewRulerDecorationCollection, OverviewRulerLane, Position, RopeExt as _, Search, Spacer, SpacerProvider, TabSize, TextDecoration,
        TextDecorationCollection,
    },
    list::ListItem,
    resizable::{ResizableState, h_resizable, resizable_panel},
    status_bar::StatusBar,
    tab::{Tab, TabBar},
    tree::{TreeItem, TreeState, tree},
    h_flex, v_flex, Icon, IconName, Sizable as _,
};
use gpui_kit::base::actions::{SelectLeft, SelectRight};
use gpui_kit::base::input::{DiagnosticColors, InputEditorStyle, InputHit, InputHitArea};
use gpui_kit::*;
use gpui_kit::prelude::FluentBuilder as _;

use crate::index::{self, Index};
use crate::quick_open::{self, QuickOpen};
use crate::symbols::{self, Symbol};
use crate::{diff, dir, git, handoff, language, open, state, vi, watch};

actions!(
    codey,
    [
        CloseWindow,
        Quit,
        Open,
        Hide,
        Minimize,
        Zoom,
        NextChange,
        PreviousChange,
        NextFile,
        PreviousFile,
        ScrollLineDown,
        ScrollLineUp,
        HalfPageDown,
        HalfPageUp,
        WordForward,
        BigWordForward,
        WordBackward,
        BigWordBackward,
        CursorDown,
        CursorUp,
        ShowAllFiles,
        ShowChangedFiles,
        FocusFile,
        TreeDown,
        TreeUp,
        TreeOpen,
        TreePreview,
        TreeParent,
        TreeCloseParent,
        TreeFirst,
        TreeLast,
        TreeRefresh,
        ToggleDiff,
        GoToFile,
        GoToSymbol,
        GoToRepositorySymbol,
        JumpToDefinition,
        NavigateBack,
        NavigateForward,
        LastFile,
        LineStart,
        LineEnd,
    ]
);

/// The file tree of directory mode (`gpui_base`'s tree key context).
const TREE_CONTEXT: &str = gpui_kit::base::tree_key_context();

/// The code editor itself, not the find box or other inputs inside it.
const EDITOR_CONTEXT: &str = "Input && mode == editor";

/// Lines kept visible above the target when jumping to a line.
const LINE_CONTEXT_ABOVE: u32 = 3;

pub struct ViewerConfig {
    pub title: String,
    /// The window title while the diff pane is shown.
    pub diff_title: String,
    pub text: String,
    /// Highlighter id; `None` is plain text.
    pub language: Option<&'static str>,
    pub language_display: &'static str,
    pub line_count: usize,
    pub lossy: bool,
    /// A language was detected but the file is over the highlighting cutoff.
    pub highlighting_off: bool,
    /// 1-based line to scroll to.
    pub initial_line: Option<u32>,
    /// Changes against `HEAD` for the gutter; `None` outside git (or for an
    /// ignored file), which leaves the gutter without the marks' strip.
    pub marks: Option<Vec<diff::Mark>>,
    /// The file's `HEAD` version, which the diff pane (⌘D) compares it
    /// with; `None` when `marks` is.
    pub base: Option<String>,
    /// The file is gone from the working tree: `text` is its `HEAD` version
    /// (the same as `base`), marked as removed, and the diff pane compares it
    /// with nothing.
    pub deleted: bool,
}

impl ViewerConfig {
    /// `Rust · 184 lines · UTF-8`, plus notes.
    fn status(&self) -> String {
        let mut status = format!(
            "{} · {} {}",
            self.language_display,
            self.line_count,
            if self.line_count == 1 { "line" } else { "lines" }
        );
        status.push_str(if self.lossy { " · UTF-8 (lossy)" } else { " · UTF-8" });
        if self.highlighting_off {
            status.push_str(" · highlighting off (large file)");
        }
        if self.deleted {
            status.push_str(" · deleted");
        }
        status
    }
}

/// A walkthrough script to run against the window. Always `None` without the
/// `walkthrough` feature.
#[cfg(feature = "walkthrough")]
pub type Script = Option<crate::walkthrough::Script>;
#[cfg(not(feature = "walkthrough"))]
pub type Script = Option<std::convert::Infallible>;

/// Window size with the diff pane shown at launch (`--diff`): room for two
/// sides.
const DIFF_WINDOW: Size<Pixels> = size(px(1400.), px(800.));
/// Window size otherwise.
const DIR_WINDOW: Size<Pixels> = size(px(1280.), px(800.));

/// Where window frames and the tree width are kept.
pub struct Memory {
    /// `None` keeps nothing (a scripted run without `CODEY_STATE_DIR`).
    pub path: Option<std::path::PathBuf>,
}

/// How the process runs its windows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// One window, opened at launch; the process ends when it closes. A
    /// binary outside `Codey.app`, and scripted runs.
    Single,
    /// `Codey.app`: windows open as requests arrive (`codey://` and file
    /// URLs); the app quits when the last one closes.
    App,
}

/// The open windows: to save each one's frame as it closes, and to find a
/// folder's window when it is asked for again.
struct Windows {
    path: Option<std::path::PathBuf>,
    /// Where the list of open windows is kept, to open them again at the next
    /// launch: `Codey.app` only.
    session: Option<std::path::PathBuf>,
    /// The app is quitting: the list was written with every window in it, and
    /// windows going away now don't change it.
    quitting: bool,
    /// The tree width saved, for the window being opened.
    tree_width: Option<f32>,
    open: Vec<OpenWindow>,
}

struct OpenWindow {
    id: WindowId,
    handle: AnyWindowHandle,
    /// The listed directory, canonical.
    root: std::path::PathBuf,
    /// `dir` or `diff`: each kind of window keeps its own frame.
    kind: &'static str,
    /// The window's latest frame, followed as it moves and resizes, since
    /// the window is gone by the time it is saved.
    frame: Option<state::Frame>,
    /// The split between the tree and the file, for the tree's width.
    tree: Entity<ResizableState>,
    view: WeakEntity<DirView>,
}

impl Global for Windows {}

/// Save one window's frame and the tree's width. A failure is only
/// reported, since the window is already gone.
fn save_window(path: Option<&std::path::Path>, w: &OpenWindow, cx: &App) {
    let (Some(path), Some(frame)) = (path, w.frame.clone()) else { return };
    let tree_width = w.tree.read(cx).sizes().first().copied().map(f32::from);
    if let Err(err) = state::save(path, w.kind, frame, tree_width) {
        eprintln!("codey: {}: {err}", path.display());
    }
}

/// Save every open window, as the app quits.
pub fn save_memory(cx: &mut App) {
    let Some(windows) = cx.try_global::<Windows>() else { return };
    for w in &windows.open {
        save_window(windows.path.as_deref(), w, cx);
    }
}

/// Write the list of open windows, to open them again at the next launch.
/// Written as windows open and close, so a crash leaves a recent list, and
/// again as the app quits, with each window's file and line as they are then.
fn save_session(cx: &mut App) {
    let Some(windows) = cx.try_global::<Windows>() else { return };
    let Some(path) = windows.session.clone().filter(|_| !windows.quitting) else { return };
    let open: Vec<_> = windows.open.iter().map(|w| (w.handle, w.view.clone(), w.root.clone(), w.frame.clone())).collect();
    let list: Vec<state::OpenWindow> = open
        .into_iter()
        .map(|(handle, view, dir, frame)| {
            // The cursor's line needs the window; a window busy elsewhere
            // (being opened, say) is listed without it.
            let place = handle
                .update(cx, |_, window, cx| view.read_with(cx, |view, cx| view.session_place(Some(window), cx)).ok())
                .ok()
                .flatten()
                .or_else(|| view.read_with(cx, |view, cx| view.session_place(None, cx)).ok());
            let (file, line, diff) = place.unwrap_or_default();
            state::OpenWindow { dir, file, line, diff, frame }
        })
        .collect();
    if let Err(err) = state::save_session(&path, &list) {
        eprintln!("codey: {}: {err}", path.display());
    }
}

/// The window's frame as `state` saves it. GPUI opens a window with its
/// content at the given size and its top-left corner at the given point,
/// on the given display, but reports the whole frame (title bar
/// included): so the corner comes from the frame and the size from the
/// content.
fn current_frame(window: &Window, cx: &App) -> state::Frame {
    let (b, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(b) => (b, false),
        WindowBounds::Maximized(b) => (b, true),
        // Fullscreen comes back as the window it was before.
        WindowBounds::Fullscreen(b) => (b, false),
    };
    let content = window.viewport_size();
    let fullscreen = matches!(window.window_bounds(), WindowBounds::Fullscreen(_));
    let (width, height) = if fullscreen { (b.size.width, b.size.height) } else { (content.width, content.height) };
    state::Frame {
        x: f32::from(b.origin.x),
        y: f32::from(b.origin.y),
        width: f32::from(width),
        height: f32::from(height),
        display: window.display(cx).and_then(|d| d.uuid().ok()).map(|id| id.to_string().to_uppercase()),
        maximized,
    }
}

/// The tree's starting width: as last saved, or the default.
fn saved_tree_width(cx: &App) -> Pixels {
    cx.try_global::<Windows>().and_then(|w| w.tree_width).map_or(TREE_WIDTH, px)
}

/// Where the window opens: its kind's saved frame, on the display it was
/// on, if that display is still there and the frame still fits on it;
/// else `default`, centred on the main display.
fn window_bounds(saved: &state::State, kind: &str, default: Size<Pixels>, cx: &App) -> (WindowBounds, Option<DisplayId>) {
    let saved = saved.windows.get(kind).and_then(|f| {
        let display = match &f.display {
            Some(id) => cx.displays().into_iter().find(|d| d.uuid().is_ok_and(|u| u.to_string().eq_ignore_ascii_case(id)))?,
            None => cx.primary_display()?,
        };
        let size = display.bounds().size;
        state::fits(f, f32::from(size.width), f32::from(size.height)).then(|| (f, display.id()))
    });
    match saved {
        Some((f, display)) => {
            let b = Bounds::new(point(px(f.x), px(f.y)), size(px(f.width), px(f.height)));
            let bounds = if f.maximized { WindowBounds::Maximized(b) } else { WindowBounds::Windowed(b) };
            (bounds, Some(display))
        }
        None => (WindowBounds::Windowed(Bounds::centered(None, default, cx)), None),
    }
}

/// Run the app: `first` opens at launch. In `Mode::App` it also opens a
/// window for each URL it is given. Either way the process ends when the
/// last window closes (GPUI doesn't do that by default on macOS).
pub fn run(first: Option<DirConfig>, memory: Memory, script: Script, mode: Mode) {
    // Without the bundled assets every icon (tree chevrons, the find bar's buttons) draws blank.
    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets).with_quit_mode(QuitMode::LastWindowClosed);
    // URLs can arrive before launching finishes, and their callback has no
    // `App`: queue them for a task to open.
    let (urls_tx, mut urls) = futures::channel::mpsc::unbounded::<String>();
    if mode == Mode::App {
        app.on_open_urls(move |list| {
            for url in list {
                let _ = urls_tx.unbounded_send(url);
            }
        });
        // The Dock icon clicked with no window open.
        app.on_reopen(|cx| {
            if cx.windows().is_empty() {
                prompt_open(cx);
            }
        });
    }
    app.run(move |cx| {
        gpui_kit::init(cx);
        fix_cpp_highlights();
        // Show scrollbars whenever the content overflows, whatever the macOS
        // "Show scroll bars" setting says (gpui-component follows it by default).
        Theme::set_scrollbar_mode(gpui_kit::base::ScrollbarMode::Always, cx);
        pick_fonts(cx);
        bind_keys(cx);
        set_menus(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &Open, cx| prompt_open(cx));
        cx.on_action(|_: &Hide, cx| cx.hide());
        let session = memory.path.as_deref().filter(|_| mode == Mode::App).map(state::session_path);
        let restore = session.as_deref().map(state::load_session).unwrap_or_default();
        cx.set_global(Windows { path: memory.path, session, quitting: false, tree_width: None, open: Vec::new() });
        cx.on_window_closed(|cx, id| {
            let windows = cx.global_mut::<Windows>();
            if let Some(ix) = windows.open.iter().position(|w| w.id == id) {
                let closed = windows.open.remove(ix);
                let path = windows.path.clone();
                save_window(path.as_deref(), &closed, cx);
                save_session(cx);
            }
        })
        .detach();
        cx.on_app_quit(|cx| {
            save_memory(cx);
            save_session(cx);
            if cx.has_global::<Windows>() {
                cx.global_mut::<Windows>().quitting = true;
            }
            async {}
        })
        .detach();
        // A scripted run stays hidden so it doesn't take focus; the runner draws its own frames.
        let hidden = script.is_some() && std::env::var_os("CODEY_WALKTHROUGH_SHOW").is_none();
        if !hidden {
            cx.activate(true);
        }

        if let Some(config) = first {
            let window = match open_dir_window(config, None, hidden, cx) {
                Ok(window) => window,
                Err(err) => {
                    eprintln!("codey: failed to open window: {err}");
                    std::process::exit(1);
                }
            };
            match script {
                #[cfg(feature = "walkthrough")]
                Some(script) => {
                    // Fades run on the wall clock, so a screenshot taken mid-fade differs
                    // from run to run. Reduced motion makes them snap.
                    cx.set_reduce_motion(true);
                    crate::walkthrough::start(script, window, cx);
                }
                #[cfg(not(feature = "walkthrough"))]
                Some(never) => match never {},
                None => {
                    let _ = window;
                }
            }
        }

        if mode == Mode::App {
            let asked = Rc::new(std::cell::Cell::new(false));
            let asked_in_loop = asked.clone();
            let (restored_tx, restored) = futures::channel::oneshot::channel::<()>();
            cx.spawn(async move |cx| {
                // The windows open at the last quit first, so a request for
                // one of their folders finds its window instead of opening
                // another.
                for w in restore {
                    let request = handoff::Request { dir: w.dir, file: w.file, line: w.line, diff: w.diff, lang: None };
                    open_incoming(handoff::Incoming::Request(request), w.frame, cx).await;
                }
                let _ = restored_tx.send(());
                while let Some(url) = urls.next().await {
                    asked_in_loop.set(true);
                    match handoff::parse_url(&url) {
                        Some(incoming) => open_incoming(incoming, None, cx).await,
                        None => eprintln!("codey: can't open {url}"),
                    }
                    quit_if_no_windows(cx);
                }
            })
            .detach();
            // Started on its own (from Finder, say) rather than for a URL,
            // with no windows to bring back: ask what to open.
            cx.spawn(async move |cx| {
                cx.background_executor().timer(LAUNCH_ASK_DELAY).await;
                let _ = restored.await;
                if !asked.get() {
                    cx.update(|cx| {
                        if cx.windows().is_empty() {
                            prompt_open(cx);
                        }
                    });
                }
            })
            .detach();
        }
    });
}

/// How long the app waits at launch for a URL before asking what to open.
const LAUNCH_ASK_DELAY: Duration = Duration::from_millis(500);

/// The Open panel: folders or files, each opened as `codey PATH` would.
fn prompt_open(cx: &mut App) {
    let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: true, multiple: true, prompt: Some("Open".into()) });
    cx.activate(true);
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = paths.await {
            for path in paths {
                open_incoming(handoff::Incoming::Path(path), None, cx).await;
            }
        }
        quit_if_no_windows(cx);
    })
    .detach();
}

/// GPUI quits as the last window closes; this covers the app ending up
/// with none without one closing: the Open panel cancelled at launch, or a
/// request that failed.
fn quit_if_no_windows(cx: &mut AsyncApp) {
    cx.update(|cx| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    });
}

/// Open what a URL or the Open panel asked for: bring the folder's window
/// to the front (showing the file, if one was asked for) or open a new
/// window, at `frame` if given (a window brought back at launch). Listing
/// and loading run off the main thread. Errors can't reach a terminal here,
/// so they go to stderr (the system log).
async fn open_incoming(incoming: handoff::Incoming, frame: Option<state::Frame>, cx: &mut AsyncApp) {
    let request = match incoming {
        handoff::Incoming::Request(request) => request,
        handoff::Incoming::Path(path) => match cx.background_spawn(async move { open::request_for_path(&path) }).await {
            Ok(request) => request,
            Err(err) => {
                eprintln!("codey: {err}");
                return;
            }
        },
    };
    let existing = cx.update(|cx| {
        cx.global::<Windows>().open.iter().find(|w| w.root == request.dir).map(|w| (w.handle, w.view.clone()))
    });
    if let Some((handle, view)) = existing {
        let _ = cx.update(|cx| {
            cx.activate(true);
            handle.update(cx, |_, window, cx| {
                if let Some(file) = &request.file {
                    let _ = view.update(cx, |view, cx| view.show_request(file, request.line, request.diff, window, cx));
                }
                window.activate_window();
            })
        });
        return;
    }
    // A file that can't be shown (binary, say) still opens its folder, with
    // the reason in place of the editor, as when it's picked in the tree.
    let (config, failed_file) = cx
        .background_spawn(async move {
            match open::dir_config(request.clone(), None) {
                Err(_) if request.file.is_some() => {
                    let failed = request.file.clone().map(|file| (file, request.line, request.diff));
                    (open::dir_config(handoff::Request { file: None, ..request }, None), failed)
                }
                result => (result, None),
            }
        })
        .await;
    cx.update(|cx| match config {
        Ok(config) => {
            cx.activate(true);
            let handle = match open_dir_window(config, frame, false, cx) {
                Ok(handle) => handle,
                Err(err) => return eprintln!("codey: failed to open window: {err}"),
            };
            let Some((file, line, diff)) = failed_file else { return };
            let view = cx.global::<Windows>().open.iter().find(|w| w.handle == handle).map(|w| w.view.clone());
            let _ = handle.update(cx, |_, window, cx| {
                if let Some(view) = view {
                    let _ = view.update(cx, |view, cx| view.show_request(&file, line, diff, window, cx));
                }
            });
        }
        Err(err) => eprintln!("codey: {err}"),
    });
}

/// How far each new window is moved from the saved frame while others are
/// open, so they don't stack exactly.
const CASCADE: f32 = 22.;

/// Open a directory window at `frame`, or where its kind's saved frame says
/// (moved a little when other windows are open). Either is used only if it
/// still fits on a connected display.
fn open_dir_window(
    config: DirConfig,
    frame: Option<state::Frame>,
    hidden: bool,
    cx: &mut App,
) -> anyhow::Result<AnyWindowHandle> {
    let (title, kind, window_size) = match &config.start {
        Some(Start { file, diff: true, .. }) => (file.diff_title.clone(), "diff", DIFF_WINDOW),
        Some(Start { file, .. }) => (file.title.clone(), "dir", DIR_WINDOW),
        None => (config.title.clone(), "dir", DIR_WINDOW),
    };
    let root = config.root.clone();
    // Read each time, so a window opens where the last one of its kind closed.
    let saved = cx.global::<Windows>().path.as_deref().map(state::load).unwrap_or_default();
    let own = frame.is_some();
    let frames = match frame {
        Some(frame) => state::State { windows: [(kind.to_string(), frame)].into(), ..Default::default() },
        None => saved.clone(),
    };
    let (mut bounds, display_id) = window_bounds(&frames, kind, window_size, cx);
    let others = cx.global::<Windows>().open.len();
    if others > 0 && !own
        && let WindowBounds::Windowed(b) = &mut bounds
    {
        let step = px(CASCADE * (others % 8) as f32);
        b.origin = point(b.origin.x + step, b.origin.y + step);
    }
    cx.global_mut::<Windows>().tree_width = saved.tree_width;
    let options = WindowOptions {
        window_bounds: Some(bounds),
        display_id,
        window_min_size: Some(size(px(400.), px(300.))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        show: !hidden,
        focus: !hidden,
        ..Default::default()
    };
    let (handle, view) = gpui_kit::open_window(options, cx, |window, cx| {
        Theme::sync_system_appearance(Some(window), cx);
        set_editor_background(cx);
        cx.new(|cx| {
            let view = DirView::new(config, window, cx);
            // Follow the window's frame, to save it when it closes.
            let id = window.window_handle().window_id();
            cx.observe_window_bounds(window, move |_, window, cx| {
                let frame = current_frame(window, cx);
                if let Some(w) = cx.global_mut::<Windows>().open.iter_mut().find(|w| w.id == id) {
                    w.frame = Some(frame);
                }
            })
            .detach();
            view
        })
    })?;
    let frame = handle.update(cx, |_, window, cx| current_frame(window, cx)).ok();
    let tree = view.read(cx).split.clone();
    cx.global_mut::<Windows>().open.push(OpenWindow {
        id: handle.window_id(),
        handle,
        root,
        kind,
        frame,
        tree,
        view: view.downgrade(),
    });
    save_session(cx);
    Ok(handle)
}

fn set_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("Codey").items([
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Codey", Hide),
            MenuItem::separator(),
            MenuItem::action("Quit Codey", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("Open…", Open),
            MenuItem::action("Go to File…", GoToFile),
            MenuItem::action("Go to Symbol…", GoToSymbol),
            MenuItem::action("Go to Symbol in Repository…", GoToRepositorySymbol),
            MenuItem::action("Go to Definition", JumpToDefinition),
            MenuItem::action("Back", NavigateBack),
            MenuItem::action("Forward", NavigateForward),
            MenuItem::action("Last File", LastFile),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("View").items([
            MenuItem::action("All Files", ShowAllFiles),
            MenuItem::action("Changed Files", ShowChangedFiles),
            MenuItem::separator(),
            MenuItem::action("Toggle Diff", ToggleDiff),
        ]),
        // GPUI makes the menu named "Window" the one macOS lists windows in.
        Menu::new("Window").items([MenuItem::action("Minimize", Minimize), MenuItem::action("Zoom", Zoom)]),
    ]);
}

fn bind_keys(cx: &mut App) {
    // vi navigation. Bound after `gpui_kit::init`, so these win over the
    // editor's own ctrl-e (end of line) and ctrl-y (redo).
    cx.bind_keys([
        KeyBinding::new("h", MoveLeft, Some(EDITOR_CONTEXT)),
        // Up and down keep a column of their own, so that the cursor can rest
        // on a line's last character (see `BlockCursor`) and still return to
        // its column on a longer line.
        KeyBinding::new("j", CursorDown, Some(EDITOR_CONTEXT)),
        KeyBinding::new("k", CursorUp, Some(EDITOR_CONTEXT)),
        KeyBinding::new("down", CursorDown, Some(EDITOR_CONTEXT)),
        KeyBinding::new("up", CursorUp, Some(EDITOR_CONTEXT)),
        KeyBinding::new("l", MoveRight, Some(EDITOR_CONTEXT)),
        KeyBinding::new("ctrl-e", ScrollLineDown, Some(EDITOR_CONTEXT)),
        KeyBinding::new("ctrl-y", ScrollLineUp, Some(EDITOR_CONTEXT)),
        KeyBinding::new("ctrl-d", HalfPageDown, Some(EDITOR_CONTEXT)),
        KeyBinding::new("ctrl-u", HalfPageUp, Some(EDITOR_CONTEXT)),
        KeyBinding::new("w", WordForward, Some(EDITOR_CONTEXT)),
        KeyBinding::new("shift-w", BigWordForward, Some(EDITOR_CONTEXT)),
        KeyBinding::new("b", WordBackward, Some(EDITOR_CONTEXT)),
        KeyBinding::new("shift-b", BigWordBackward, Some(EDITOR_CONTEXT)),
        KeyBinding::new("0", LineStart, Some(EDITOR_CONTEXT)),
        // Shift+4 on a US keyboard: GPUI matches the character typed.
        KeyBinding::new("$", LineEnd, Some(EDITOR_CONTEXT)),
        // The editor's own find, as ⌘F.
        KeyBinding::new("/", Search, Some(EDITOR_CONTEXT)),
    ]);
    cx.bind_keys([
        KeyBinding::new("f7", NextChange, None),
        KeyBinding::new("shift-f7", PreviousChange, None),
        KeyBinding::new("alt-f7", NextFile, None),
        KeyBinding::new("shift-alt-f7", PreviousFile, None),
        // The tree binds only the arrow keys itself. The rest follow vi and NERDTree.
        // Up and down replace the tree's own, which wrap around at the ends.
        KeyBinding::new("down", TreeDown, Some(TREE_CONTEXT)),
        KeyBinding::new("up", TreeUp, Some(TREE_CONTEXT)),
        KeyBinding::new("j", TreeDown, Some(TREE_CONTEXT)),
        KeyBinding::new("k", TreeUp, Some(TREE_CONTEXT)),
        KeyBinding::new("h", SelectLeft, Some(TREE_CONTEXT)),
        KeyBinding::new("l", SelectRight, Some(TREE_CONTEXT)),
        KeyBinding::new("enter", TreeOpen, Some(TREE_CONTEXT)),
        KeyBinding::new("o", TreeOpen, Some(TREE_CONTEXT)),
        KeyBinding::new("g o", TreePreview, Some(TREE_CONTEXT)),
        KeyBinding::new("p", TreeParent, Some(TREE_CONTEXT)),
        KeyBinding::new("x", TreeCloseParent, Some(TREE_CONTEXT)),
        KeyBinding::new("g g", TreeFirst, Some(TREE_CONTEXT)),
        KeyBinding::new("shift-g", TreeLast, Some(TREE_CONTEXT)),
        KeyBinding::new("shift-r", TreeRefresh, Some(TREE_CONTEXT)),
        // Only in the tree, so Escape in the editor still closes find.
        KeyBinding::new("escape", FocusFile, Some(TREE_CONTEXT)),
    ]);
    quick_open::bind_keys(cx);
    // Ctrl+Tab on every platform, as in browsers and IDEs.
    cx.bind_keys([KeyBinding::new("ctrl-tab", LastFile, None)]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-0", ShowChangedFiles, None),
        KeyBinding::new("cmd-d", ToggleDiff, None),
        KeyBinding::new("cmd-o", GoToFile, None),
        KeyBinding::new("cmd-r", GoToSymbol, None),
        KeyBinding::new("cmd-shift-r", GoToRepositorySymbol, None),
        KeyBinding::new("cmd-b", JumpToDefinition, None),
        KeyBinding::new("cmd-[", NavigateBack, None),
        KeyBinding::new("cmd-]", NavigateForward, None),
        // The editor's own ⌘[ / ⌘] (outdent, indent) would win there otherwise.
        KeyBinding::new("cmd-[", NavigateBack, Some(EDITOR_CONTEXT)),
        KeyBinding::new("cmd-]", NavigateForward, Some(EDITOR_CONTEXT)),
        KeyBinding::new("cmd-1", ShowAllFiles, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-shift-o", Open, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-m", Minimize, None),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-0", ShowChangedFiles, None),
        // Ctrl+D is vi's half page down.
        KeyBinding::new("ctrl-shift-d", ToggleDiff, None),
        KeyBinding::new("ctrl-o", GoToFile, None),
        KeyBinding::new("ctrl-r", GoToSymbol, None),
        KeyBinding::new("ctrl-shift-r", GoToRepositorySymbol, None),
        KeyBinding::new("ctrl-b", JumpToDefinition, None),
        // Alt+←/→ move by word in the editor.
        KeyBinding::new("ctrl-alt-left", NavigateBack, None),
        KeyBinding::new("ctrl-alt-right", NavigateForward, None),
        KeyBinding::new("ctrl-1", ShowAllFiles, None),
        KeyBinding::new("ctrl-w", CloseWindow, None),
        KeyBinding::new("ctrl-q", Quit, None),
        KeyBinding::new("ctrl-shift-o", Open, None),
        KeyBinding::new("alt-f4", CloseWindow, None),
    ]);
}

/// A read-only editor state with codey's settings.
fn new_editor<V>(
    text: String,
    language: Option<&'static str>,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Entity<EditorState> {
    cx.new(|cx| {
        let mut state = EditorState::new(window, cx)
            .line_number(true)
            .soft_wrap(false)
            .folding(false)
            .scroll_bounce(false)
            // Change marks sit between the line numbers and the text.
            .gutter_order([GutterColumn::FoldIcons, GutterColumn::Decorations, GutterColumn::LineNumbers])
            .gutter_decorations_width(px(CHANGE_MARK_WIDTH))
            .tab_size(TabSize { tab_size: 4, hard_tabs: false });
        if let Some(lang) = language {
            state = state.language(lang);
        }
        state.default_value(text)
    })
}

/// Width of the change marks' strip in the gutter, in px.
const CHANGE_MARK_WIDTH: f32 = 4.;

/// Space between the gutter and the text, in px (the editor's default is 6).
const GUTTER_GAP: f32 = 10.;

/// The changes against `HEAD`, marked in an editor's gutter and on its
/// scrollbar track. The strip appears with the first file that has marks
/// (one in git) and then stays, so the text doesn't shift between files.
#[derive(Default)]
struct ChangeMarks {
    shown: Option<(GutterDecorationCollection, OverviewRulerDecorationCollection)>,
    /// Where each change starts, in byte offsets, for F7 / Shift+F7.
    starts: Vec<usize>,
}

impl ChangeMarks {
    fn show(&mut self, editor: &Entity<EditorState>, marks: Option<&[diff::Mark]>, cx: &mut App) {
        let marks = marks.unwrap_or_default();
        self.starts = marks.iter().map(|m| m.bytes.start).collect();
        if self.shown.is_none() && marks.is_empty() {
            return;
        }
        let theme = cx.theme();
        let colored: Vec<(Range<usize>, Hsla)> = marks
            .iter()
            .map(|m| {
                let color = match m.kind {
                    diff::MarkKind::Added => theme.success,
                    diff::MarkKind::Modified => theme.info,
                    diff::MarkKind::Deleted | diff::MarkKind::Removed => theme.danger,
                };
                (m.bytes.clone(), color)
            })
            .collect();
        let gutter: Vec<_> = colored.iter().map(|(r, c)| GutterDecoration::new(r.clone()).with_color(*c)).collect();
        let ruler: Vec<_> = colored
            .iter()
            .map(|(r, c)| OverviewRulerDecoration::new(r.clone()).with_color(*c).with_lane(OverviewRulerLane::Left))
            .collect();
        match &self.shown {
            Some((g, o)) => {
                g.set(gutter, cx);
                o.set(ruler, cx);
            }
            None => {
                self.shown = Some(editor.update(cx, |state, cx| {
                    (
                        state.create_gutter_decorations_collection(gutter, cx),
                        state.create_overview_ruler_decorations_collection(ruler, cx),
                    )
                }));
            }
        }
    }
}

/// The 0-based line each change starts on. The empty line after a final
/// newline can't hold the cursor, so a removal at the end of the text is on
/// the line above.
fn change_lines(editor: &Entity<EditorState>, marks: &ChangeMarks, cx: &App) -> Vec<usize> {
    let text = editor.read(cx).text();
    let mut last = text.lines_len().saturating_sub(1);
    if last > 0 && text.line_start_offset(last) == text.len() {
        last -= 1;
    }
    marks.starts.iter().map(|&at| (text.offset_to_position(at).line as usize).min(last)).collect()
}

/// F7 / Shift+F7 outside diff mode: put the cursor on the first line of the
/// next or previous change after or before the cursor's line. Returns false,
/// doing nothing, past the last change (or before the first).
fn jump_to_change(editor: &Entity<EditorState>, marks: &ChangeMarks, down: bool, window: &mut Window, cx: &mut App) -> bool {
    let lines = change_lines(editor, marks, cx);
    let here = editor.read(cx).cursor_position().line as usize;
    match diff::step(&lines, here, down) {
        Some(row) => {
            place_line(editor, row as u32, window, cx);
            true
        }
        None => false,
    }
}

/// Add `place` to the end of `history`, unless it is where the last one is,
/// dropping the oldest past `MAX_HISTORY`.
fn push_place(history: &mut Vec<Place>, place: Place) {
    if history.last().is_some_and(|last| last.same_as(&place)) {
        history.pop();
    }
    history.push(place);
    if history.len() > MAX_HISTORY {
        history.remove(0);
    }
}

/// A pixel length as the `f64` the editor's scroll offsets use.
fn px_f64(px: Pixels) -> f64 {
    f64::from(f32::from(px))
}

/// Put the cursor on `row` (0-based), placed near the top like a `--line`
/// target.
fn place_line(editor: &Entity<EditorState>, row: u32, window: &mut Window, cx: &mut App) {
    let Some(line_height) = editor.read(cx).line_height() else {
        return;
    };
    editor.update(cx, |state, cx| {
        state.set_cursor_position(Position::new(row, 0), window, cx);
        let top = row.saturating_sub(LINE_CONTEXT_ABOVE) as f64;
        state.set_scroll_y_f64(-top * px_f64(line_height), cx);
    });
}

/// A vi scroll command.
#[derive(Clone, Copy)]
enum ViScroll {
    /// ctrl-e / ctrl-y: the view moves by one line; the cursor stays, unless
    /// that would leave it off screen, when it moves to the top or bottom line.
    Line { down: bool },
    /// ctrl-d / ctrl-u: the view and the cursor move by half a page.
    HalfPage { down: bool },
}

/// Apply a vi scroll command to `editor`.
fn vi_scroll(editor: &Entity<EditorState>, cmd: ViScroll, window: &mut Window, cx: &mut App) {
    editor.update(cx, |state, cx| {
        let Some(line_height) = state.line_height() else { return };
        let line_height = px_f64(line_height);
        let (lines, down, move_cursor) = match cmd {
            ViScroll::Line { down } => (1, down, false),
            ViScroll::HalfPage { down } => {
                let viewport = px_f64(state.input_bounds().size.height);
                (((viewport / line_height) / 2.0).floor().max(1.0) as u32, down, true)
            }
        };
        let delta = f64::from(lines) * line_height;
        // Scroll offsets are negative going down.
        state.scroll_by_y_f64(if down { -delta } else { delta }, cx);
        if !move_cursor {
            pin_cursor_on_screen(state, line_height, window, cx);
        } else {
            let pos = state.cursor_position();
            let last = state.text().lines_len().saturating_sub(1) as u32;
            let line = if down { (pos.line + lines).min(last) } else { pos.line.saturating_sub(lines) };
            // The column is clamped to the line's length.
            state.set_cursor_position(Position::new(line, pos.character), window, cx);
        }
    });
}

/// After a scroll, move the cursor (keeping its column) onto the first or last
/// visible line if it has gone off the top or bottom of the view. A line cut
/// off at the edge counts as visible; the editor then scrolls it fully into
/// view, which lines the rows up with that edge for the next press.
fn pin_cursor_on_screen(state: &mut EditorState, line_height: f64, window: &mut Window, cx: &mut Context<EditorState>) {
    let viewport = px_f64(state.input_bounds().size.height);
    let top = -state.scroll_y_f64();
    let pos = state.cursor_position();
    let last_line = state.text().lines_len().saturating_sub(1);
    let map = state.display_map();
    // Display rows count padding rows (diff mode); lines don't.
    let last_row = map.buffer_line_to_display_row(last_line);
    // Tolerate float noise when rows line up exactly with an edge.
    const EPS: f64 = 1e-3;
    let top_row = ((top / line_height + EPS).floor().max(0.0) as usize).min(last_row);
    let bottom_row = (((top + viewport) / line_height - EPS).ceil().max(1.0) as usize - 1).max(top_row);
    let row = map.buffer_line_to_display_row(pos.line as usize);
    let line = if row < top_row {
        // The first line starting at or below the top row.
        let l = map.display_row_to_buffer_line(top_row);
        if map.buffer_line_to_display_row(l) < top_row { l + 1 } else { l }
    } else if row > bottom_row {
        // The last line starting at or above the bottom row.
        let l = map.display_row_to_buffer_line(bottom_row);
        if map.buffer_line_to_display_row(l) > bottom_row { l.saturating_sub(1) } else { l }
    } else {
        return;
    };
    state.set_cursor_position(Position::new(line.min(last_line) as u32, pos.character), window, cx);
}

/// vi `w` / `W`: move the cursor to the start of the next word; `b` / `B`
/// (`back`): to the start of this word or the one before.
fn word_motion(editor: &Entity<EditorState>, back: bool, big: bool, window: &mut Window, cx: &mut App) {
    editor.update(cx, |state, cx| {
        let text = state.text();
        let at = state.cursor();
        let to = if back {
            // Read backwards only as far as the motion needs.
            let before = std::iter::successors(previous_char(text, at), |&(from, _)| previous_char(text, from));
            let steps = vi::previous_word_start(before.clone().map(|(_, c)| c), big);
            before.take(steps).last().map_or(at, |(from, _)| from)
        } else {
            let steps = vi::next_word_start(text.chars_at(at), big);
            at + text.chars_at(at).take(steps).map(char::len_utf8).sum::<usize>()
        };
        let pos = text.offset_to_position(to);
        state.set_cursor_position(pos, window, cx);
    });
}

/// Preferred code font, used when installed: JetBrains Mono without ligatures.
const PREFERRED_FONT: &str = "JetBrains Mono NL";

/// Preferred font for everything but code (tree, tabs, find box, headers,
/// status bar), used when installed.
const PREFERRED_UI_FONT: &str = "Inter";

/// The font family the code editors use.
struct CodeFont(SharedString);

impl Global for CodeFont {}

/// Whether the system has the font family `family`. Resolving one family is
/// much cheaper than listing every installed font (about 50 ms).
fn font_installed(family: &'static str, cx: &App) -> bool {
    let wanted = font(family);
    let text = cx.text_system();
    // A font that fails to load resolves to a fallback, whose id maps back to
    // a different font.
    text.get_font_for_id(text.resolve_font(&wanted)).as_ref() == Some(&wanted)
}

/// The code editors' background in light mode: a warm off-white, after
/// JetBrains' light theme. Only the editors (and their gutters) use it; the
/// tree, headers and status bar keep the theme's colours.
const LIGHT_EDITOR_BACKGROUND: u32 = 0xF6F6EF;

/// Give the code editors their own background. The dark theme keeps its own.
fn set_editor_background(cx: &mut App) {
    if cx.theme().is_dark() {
        return;
    }
    let theme = Theme::global_mut(cx);
    let mut highlight = (*theme.highlight_theme).clone();
    let bg: Hsla = rgb(LIGHT_EDITOR_BACKGROUND).into();
    highlight.style.editor_background = Some(bg);
    highlight.style.editor_gutter_background = Some(bg);
    theme.highlight_theme = std::sync::Arc::new(highlight);
}

/// The background behind code, for drawing the block cursor's character.
fn editor_background(theme: &Theme) -> Hsla {
    theme.highlight_theme.style.editor_background.unwrap_or(theme.background)
}

/// tree-sitter-cpp's highlight query only covers what C++ adds to C: upstream
/// expects it to be used after tree-sitter-c's query (see the grammar's
/// `tree-sitter.json`), but gpui-component registers it alone, so C++ files get
/// no comments, strings, numbers or most keywords. Register the two together.
/// The C++ query goes last because later captures win.
fn fix_cpp_highlights() {
    use gpui_kit::component::highlighter::LanguageRegistry;
    let registry = LanguageRegistry::singleton();
    let (Some(c), Some(mut cpp)) = (registry.language("c"), registry.language("cpp")) else {
        return;
    };
    cpp.highlights = format!("{}\n{}", c.highlights, cpp.highlights).into();
    registry.register("cpp", &cpp);
}

/// Use the preferred code and UI fonts where the system has them, else the theme's.
fn pick_fonts(cx: &mut App) {
    let code = if font_installed(PREFERRED_FONT, cx) { PREFERRED_FONT.into() } else { cx.theme().mono_font_family.clone() };
    cx.set_global(CodeFont(code));
    if font_installed(PREFERRED_UI_FONT, cx) {
        Theme::global_mut(cx).font_family = PREFERRED_UI_FONT.into();
    }
}

/// A block cursor. The editor only draws a thin caret, so the character under
/// it is drawn inverted (caret colour behind, background colour as ink). The
/// thin caret is the same colour and sits at the block's left edge, so it
/// disappears into it. At the end of a line there is no character to invert
/// and the thin caret shows alone. A tab is several cells wide, so, as in vi,
/// its block is one cell at the tab's last column, drawn by `tab_block`.
/// Shown only while the editor has focus, like the caret.
struct BlockCursor {
    editor: Entity<EditorState>,
    decorations: TextDecorationCollection,
    /// The block at the end of a line, where there's no character to invert.
    line_end: RangeDecorationCollection,
    /// The character under the cursor.
    shown: Option<(Range<usize>, char)>,
    /// The character column up and down aim for, kept while they move the
    /// cursor through shorter lines.
    goal: Option<usize>,
    /// Where the last up or down left the cursor. Any other move forgets `goal`.
    moved_to: Option<usize>,
}

impl BlockCursor {
    fn new(editor: &Entity<EditorState>, cx: &mut App) -> Self {
        let (decorations, line_end) = editor.update(cx, |state, cx| {
            (state.create_decorations_collection(Vec::new(), cx), state.create_range_decorations_collection(Vec::new(), cx))
        });
        Self { editor: editor.clone(), decorations, line_end, shown: None, goal: None, moved_to: None }
    }

    /// Follow the cursor and focus. Cheap when nothing changed, so it can run
    /// on every notification from the editor.
    fn refresh(&mut self, window: &Window, cx: &mut App) {
        let focused = self.editor.focus_handle(cx).is_focused(window);
        if focused && self.rest_on_line(cx) {
            // Moving the cursor notifies again, and that refresh draws it.
            return;
        }
        if self.moved_to != Some(self.editor.read(cx).cursor()) {
            self.goal = None;
            self.moved_to = None;
        }
        let want = if focused {
            let state = self.editor.read(cx);
            let at = state.cursor();
            state.text().chars_at(at).next().map(|c| (at..at + c.len_utf8(), c))
        } else {
            None
        };
        if want == self.shown {
            return;
        }
        self.shown = want.clone();
        match want {
            // A newline has no glyph to invert: fill its cell instead.
            Some((range, '\n')) => {
                self.decorations.clear(cx);
                let fill = RangeDecoration::new(range).with_style(RangeDecorationStyle::Fill).with_color(cx.theme().caret);
                self.line_end.set(vec![fill], cx);
            }
            // A tab spans several cells: `tab_block` draws one of them.
            Some((_, '\t')) => {
                self.decorations.clear(cx);
                self.line_end.clear(cx);
            }
            Some((range, _)) => {
                self.line_end.clear(cx);
                let theme = cx.theme();
                let style = HighlightStyle {
                    color: Some(editor_background(theme)),
                    background_color: Some(theme.caret),
                    ..Default::default()
                };
                self.decorations.set(vec![TextDecoration::new(range, style)], cx);
            }
            None => {
                self.decorations.clear(cx);
                self.line_end.clear(cx);
            }
        }
    }

    /// The editor's text was replaced, which stretches the block over the
    /// new text: take it away, and draw it again at the next refresh even
    /// if the cursor is on the same character as before (two files that
    /// start alike).
    fn text_replaced(&mut self, cx: &mut App) {
        self.shown = None;
        self.decorations.clear(cx);
        self.line_end.clear(cx);
    }

    /// As in vi's normal mode, keep the cursor on its line's last character
    /// rather than past it. Leaves a selection alone. Returns whether it moved.
    fn rest_on_line(&mut self, cx: &mut App) -> bool {
        let state = self.editor.read(cx);
        if !state.selected_range().is_empty() {
            return false;
        }
        let text = state.text();
        let start = state.cursor();
        let mut at = start;
        loop {
            let prev = previous_char(text, at);
            if !vi::past_line_end(prev.map(|(_, c)| c), text.chars_at(at).next()) {
                break;
            }
            at = prev.expect("past_line_end needs a character before").0;
        }
        if at == start {
            return false;
        }
        // Keep up and down's column if they landed past the end.
        if self.moved_to == Some(start) {
            self.moved_to = Some(at);
        }
        self.editor.update(cx, |state, cx| state.set_selected_range(at..at, cx));
        true
    }

    /// Move the cursor one line down or up, aiming for the column it had
    /// before the run of up and down moves began. Stops at the first and last
    /// lines (not counting the empty line after a final newline).
    fn vertical(&mut self, down: bool, cx: &mut App) {
        let state = self.editor.read(cx);
        let text = state.text();
        let here = text.offset_to_position(state.cursor());
        let goal = self.goal.unwrap_or(here.character as usize);
        let mut last = text.lines_len().saturating_sub(1);
        if last > 0 && text.line_start_offset(last) == text.len() {
            last -= 1;
        }
        let line = here.line as usize;
        let line = if down { (line + 1).min(last) } else { line.saturating_sub(1) };
        let start = text.line_start_offset(line);
        let len = text.chars_at(start).take_while(|&c| c != '\n').count();
        let column = vi::vertical_column(goal, len);
        let to = start + text.chars_at(start).take(column).map(char::len_utf8).sum::<usize>();
        self.goal = Some(goal);
        self.moved_to = Some(to);
        self.editor.update(cx, |state, cx| state.set_selected_range(to..to, cx));
    }

    /// vi `0` / `$`: the first or last character of the cursor's line (its
    /// newline, if empty). After `$`, up and down keep to the ends of lines.
    fn line_edge(&mut self, end: bool, cx: &mut App) {
        let state = self.editor.read(cx);
        let text = state.text();
        let start = text.line_start_offset(text.offset_to_position(state.cursor()).line as usize);
        let to = if end {
            let len = text.chars_at(start).take_while(|&c| c != '\n').count();
            start + text.chars_at(start).take(len.saturating_sub(1)).map(char::len_utf8).sum::<usize>()
        } else {
            start
        };
        self.goal = end.then_some(usize::MAX);
        self.moved_to = end.then_some(to);
        self.editor.update(cx, |state, cx| state.set_selected_range(to..to, cx));
    }

    /// Keep `block` in step with its editor's cursor and focus.
    fn subscribe<V: 'static>(
        editor: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<V>,
        block: impl Fn(&mut V) -> &mut BlockCursor + Copy + 'static,
    ) -> Vec<Subscription> {
        let focus = editor.focus_handle(cx);
        vec![
            cx.observe_in(editor, window, move |view, _, window, cx| block(view).refresh(window, cx)),
            cx.on_focus(&focus, window, move |view, window, cx| block(view).refresh(window, cx)),
            cx.on_blur(&focus, window, move |view, window, cx| block(view).refresh(window, cx)),
        ]
    }
}

/// The character before `at` in `text`, with its offset.
fn previous_char(text: &gpui_kit::base::input::Rope, at: usize) -> Option<(usize, char)> {
    if at == 0 {
        return None;
    }
    let pos = text.offset_to_position(at);
    let from = if pos.character > 0 {
        text.position_to_offset(&Position::new(pos.line, pos.character - 1))
    } else {
        at - 1 // the previous line's newline
    };
    text.chars_at(from).next().map(|c| (from, c))
}

/// The font family code is shown in.
fn code_font(cx: &App) -> SharedString {
    cx.try_global::<CodeFont>().map_or_else(|| cx.theme().mono_font_family.clone(), |f| f.0.clone())
}

/// The `Editor` element as codey shows it, with the block cursor's cell drawn
/// over it when the cursor rests on a tab. Without `current_line` the editor
/// draws no band behind the cursor's line (the diff draws its own).
fn editor_element(state: &Entity<EditorState>, current_line: bool, cx: &App) -> Div {
    let editor = Editor::new(state)
        .readonly(true)
        .bordered(false)
        .p_0()
        .size_full()
        .font_family(code_font(cx))
        .text_size(cx.theme().mono_font_size)
        // Room between the change marks (or the line numbers) and the text.
        .gutter_style(GutterStyle::default().with_gap(px(GUTTER_GAP)));
    div()
        .relative()
        .flex_1()
        .h(relative(1.))
        .w_full()
        .min_w_0()
        .min_h_0()
        .child(editor)
        .child(tab_block(state, current_line).absolute().top_0().left_0().size_full())
        .child(wrap_marks(state.clone()).absolute().top_0().left_0().size_full())
}

/// The mark at the end of each soft-wrapped row, where its line continues on
/// the next row.
const WRAP_MARK: &str = "↩";

/// Paints a `WRAP_MARK` at the right end of every visible row that a soft wrap
/// breaks, from the rows the editor laid out this frame. Nothing to do unless
/// some line wraps.
fn wrap_marks(editor: Entity<EditorState>) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let (marks, right, line_height) = {
                let state = editor.read(cx);
                let map = state.display_map();
                let (Some(line_height), Some(text)) = (state.line_height(), state.text_bounds()) else { return };
                let rows = map.display_row_count();
                if rows == 0 || map.wrap_row_count() <= map.buffer_line_count() {
                    return;
                }
                let lh = px_f64(line_height);
                let first_row = ((-state.scroll_y_f64() / lh).floor().max(0.0) as usize).min(rows - 1);
                let last_row = (first_row + (px_f64(bounds.size.height) / lh).ceil() as usize + 1).min(rows - 1);
                let lines = map.display_row_to_buffer_line(first_row)..=map.display_row_to_buffer_line(last_row);
                let mut marks = Vec::new();
                for line in lines {
                    let Some(row) = state.row_bounds(line) else { continue };
                    let wrapped = (row.size.height / line_height).round() as usize;
                    marks.extend((0..wrapped.saturating_sub(1)).map(|k| row.origin.y + line_height * k as f32));
                }
                (marks, text.right(), line_height)
            };
            if marks.is_empty() {
                return;
            }
            let theme = cx.theme();
            let run = TextRun {
                len: WRAP_MARK.len(),
                font: font(code_font(cx)),
                color: theme.muted_foreground,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window.text_system().shape_line(WRAP_MARK.into(), theme.mono_font_size, &[run], None);
            // In the margin the editor leaves right of wrapped text.
            let x = right - shaped.width;
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                for y in marks {
                    let _ = shaped.paint(point(x, y), line_height, TextAlign::Left, None, window, cx);
                }
            });
        },
    )
}

/// The block cursor on a tab. As in vi, it is one cell wide, at the tab's
/// last column. The editor can only decorate the whole tab, so this paints
/// the cell itself, after the editor. It also hides the editor's thin caret
/// for the frame, which would otherwise stand at the tab's left edge: the
/// editor reads its style when it paints, which comes after every prepaint.
/// Without `current_line` it also takes the current-line band out of the
/// style, every frame, since the editor's own render puts it back.
fn tab_block(state: &Entity<EditorState>, current_line: bool) -> Canvas<Option<Bounds<Pixels>>> {
    let state = state.clone();
    canvas(
        move |_, window, cx| {
            let block = tab_cell(&state, window, cx);
            if block.is_some() || !current_line {
                let style = editor_style(block.is_none(), current_line, cx);
                state.update(cx, |editor, _| editor.set_editor_style(style));
            }
            block
        },
        |bounds, block, window, cx| {
            if let Some(block) = block {
                let caret = cx.theme().caret;
                window.with_content_mask(Some(ContentMask { bounds }), |window| window.paint_quad(fill(block, caret)));
            }
        },
    )
}

/// Where the block cursor's cell goes when the focused editor's cursor rests
/// on a tab.
fn tab_cell(state: &Entity<EditorState>, window: &Window, cx: &App) -> Option<Bounds<Pixels>> {
    if !state.focus_handle(cx).is_focused(window) {
        return None;
    }
    // The editor laid itself out in its own prepaint, just before.
    let editor = state.read(cx);
    let at = editor.cursor();
    if editor.text().chars_at(at).next() != Some('\t') {
        return None;
    }
    let tab = editor.range_to_bounds(&(at..at + 1))?;
    let cell = code_cell_width(window, cx).min(tab.size.width);
    let block = Bounds::new(point(tab.right() - cell, tab.top()), size(cell, tab.size.height));
    // Scrolled sideways under the gutter, it stays hidden like the text.
    let hit = editor.hit_test(block.center());
    if !matches!(hit, Some(InputHit { area: InputHitArea::Text { .. }, .. })) {
        return None;
    }
    Some(block)
}

/// The width of one character cell in the code font.
fn code_cell_width(window: &Window, cx: &App) -> Pixels {
    let text = window.text_system();
    let id = text.resolve_font(&font(code_font(cx)));
    text.layout_width(id, cx.theme().mono_font_size, ' ')
}

/// The style gpui-component's `Input` gives the editor on every render, but
/// with the caret transparent unless `caret`, and no current-line band unless
/// `current_line`. Folding is off, so there is no fold icon.
fn editor_style(caret: bool, current_line: bool, cx: &App) -> InputEditorStyle {
    let theme = cx.theme();
    let style = &theme.highlight_theme.style;
    InputEditorStyle {
        foreground: theme.foreground,
        muted_foreground: theme.muted_foreground,
        background: style.editor_background.unwrap_or_else(|| theme.input_background()),
        border: theme.border,
        selection: theme.selection,
        caret: if caret { theme.caret } else { transparent_black() },
        diagnostics: DiagnosticColors {
            error: style.status.error(cx),
            warning: style.status.warning(cx),
            info: style.status.info(cx),
            hint: style.status.hint(cx),
        },
        highlight_styles: theme.highlight_theme.clone(),
        editor_invisible: style.editor_invisible,
        editor_active_line: style.editor_active_line.filter(|_| current_line),
        editor_gutter_background: style.editor_gutter_background,
        fold_icon_renderer: None,
    }
}

/// Where the diff pane puts the cursor and the view when it shows a file.
#[derive(Clone, Copy)]
enum DiffPlace {
    FirstChange,
    LastChange,
    /// The working-tree side's cursor on `line` (0-based) at `column`, with
    /// that line `from_top` rows below the top of the view, as it was in the
    /// editor.
    Line { line: usize, column: u32, from_top: f64 },
}

/// The right side of the window: the file's editor or, while ⌘D has it on
/// and the file has a `HEAD` version, the diff pane in its place.
struct FilePane {
    editor: Entity<EditorState>,
    marks: ChangeMarks,
    block: BlockCursor,
    /// Made the first time it is shown.
    diff: Option<Entity<DiffPane>>,
    /// ⌘D's toggle. It stays on as other files are opened.
    diff_on: bool,
    /// The shown file, with its text moved into the editor.
    file: Option<ViewerConfig>,
    /// Counts the files shown, so the diff pane knows when it's out of date.
    generation: u64,
    diff_generation: u64,
    /// The shown file is gone from disk; its last text stays.
    deleted: bool,
    /// The shown file's symbols, read on the first ⌘R, with the `generation`
    /// they were read for.
    symbols: Option<(u64, Rc<Vec<Symbol>>)>,
}

impl FilePane {
    fn new<V: 'static>(
        window: &mut Window,
        cx: &mut Context<V>,
        this: impl Fn(&mut V) -> &mut FilePane + Copy + 'static,
    ) -> (Self, Vec<Subscription>) {
        let editor = new_editor(String::new(), None, window, cx);
        let block = BlockCursor::new(&editor, cx);
        let subscriptions = BlockCursor::subscribe(&editor, window, cx, move |view: &mut V| &mut this(view).block);
        let pane = Self {
            editor,
            marks: ChangeMarks::default(),
            block,
            diff: None,
            diff_on: false,
            file: None,
            generation: 0,
            diff_generation: 0,
            deleted: false,
            symbols: None,
        };
        (pane, subscriptions)
    }

    /// The shown file can be compared with `HEAD`.
    fn has_diff(&self) -> bool {
        self.file.as_ref().is_some_and(|f| f.base.is_some())
    }

    fn showing_diff(&self) -> bool {
        self.diff_on && self.has_diff()
    }

    /// Show `config`: in the editor, and in the diff pane too while that is
    /// shown, at its first change (or its last, with `at_last_change`).
    fn load<V: 'static>(&mut self, mut config: ViewerConfig, at_last_change: bool, window: &mut Window, cx: &mut Context<V>) {
        let text = std::mem::take(&mut config.text);
        self.editor.update(cx, |state, cx| {
            // An empty name is the editor's plain text.
            state.set_highlighter(config.language.unwrap_or(""), cx);
            state.set_soft_wrap(language::soft_wraps(config.language), window, cx);
            state.set_value(text, window, cx);
        });
        self.block.text_replaced(cx);
        // After `set_value`, so the ranges are offsets into the new text.
        self.marks.show(&self.editor, config.marks.as_deref(), cx);
        self.file = Some(config);
        self.generation += 1;
        self.deleted = false;
        if self.showing_diff() {
            let at = if at_last_change { DiffPlace::LastChange } else { DiffPlace::FirstChange };
            self.refresh_diff(at, window, cx);
        }
    }

    /// Show `config`, the shown file read again from disk, keeping the cursor
    /// on the same line and column and the view where it was (in the diff
    /// pane too). False if nothing changed.
    fn reload<V: 'static>(&mut self, mut config: ViewerConfig, window: &mut Window, cx: &mut Context<V>) -> bool {
        let was_deleted = std::mem::take(&mut self.deleted);
        let Some(old) = &self.file else {
            self.load(config, false, window, cx);
            return true;
        };
        let same_text = {
            let text = self.editor.read(cx).text();
            text.len() == config.text.len() && *text == config.text
        };
        if same_text && old.base == config.base && old.deleted == config.deleted {
            // Touched, or written with the same bytes.
            return was_deleted;
        }
        let new_language = old.language != config.language;
        let diff_at = match &self.diff {
            Some(diff) if self.showing_diff() => Some(diff.read(cx).cursor_line(window, cx)),
            _ => None,
        };
        if !same_text {
            let text = std::mem::take(&mut config.text);
            let (pos, scroll) = {
                let state = self.editor.read(cx);
                (state.cursor_position(), state.scroll_offset())
            };
            self.editor.update(cx, |state, cx| {
                if new_language {
                    state.set_highlighter(config.language.unwrap_or(""), cx);
                    state.set_soft_wrap(language::soft_wraps(config.language), window, cx);
                }
                state.set_value(text, window, cx);
                let last = state.text().lines_len().saturating_sub(1) as u32;
                // The cursor first: putting it there asks the editor to
                // reveal it, and the scroll set after this replaces that.
                move_cursor(state, Position::new(pos.line.min(last), pos.character), cx);
                state.set_scroll_offset(scroll, cx);
            });
            self.block.text_replaced(cx);
        }
        config.text = String::new();
        self.marks.show(&self.editor, config.marks.as_deref(), cx);
        self.file = Some(config);
        self.generation += 1;
        if let Some((line, column, from_top)) = diff_at
            && self.has_diff()
        {
            self.refresh_diff(DiffPlace::Line { line, column, from_top }, window, cx);
        }
        true
    }

    /// Bring the diff pane up to date with the shown file and place it.
    fn refresh_diff<V: 'static>(&mut self, at: DiffPlace, window: &mut Window, cx: &mut Context<V>) {
        let Some(file) = &self.file else { return };
        let Some(base) = &file.base else { return };
        let diff = self.diff.get_or_insert_with(|| cx.new(|cx| DiffPane::new(window, cx))).clone();
        if self.diff_generation == self.generation {
            diff.update(cx, |d, cx| d.place(at, window, cx, 0));
            return;
        }
        // A deleted file's editor shows its `HEAD` text; the working tree has none.
        let text = if file.deleted { String::new() } else { self.editor.read(cx).text().to_string() };
        let page = diff_page(file, base, text);
        diff.update(cx, |d, cx| d.show(page, at, window, cx));
        self.diff_generation = self.generation;
    }

    /// ⌘D: swap the editor and the diff pane, keeping the cursor's line where
    /// it is on screen. Does nothing for a file without a `HEAD` version.
    fn toggle<V: 'static>(&mut self, window: &mut Window, cx: &mut Context<V>) {
        if !self.has_diff() {
            return;
        }
        let had_focus = self.is_focused(window, cx);
        if self.showing_diff() {
            let diff = self.diff.clone().expect("a shown diff pane exists");
            let (line, column, from_top) = diff.read(cx).cursor_line(window, cx);
            self.diff_on = false;
            place_at(self.editor.clone(), line, column, from_top, window, cx, 0);
        } else {
            let state = self.editor.read(cx);
            let pos = state.cursor_position();
            let from_top = state.line_height().map_or(0.0, |lh| f64::from(pos.line) + state.scroll_y_f64() / px_f64(lh));
            self.diff_on = true;
            // A deleted file's editor shows the `HEAD` side, whose lines the
            // (empty) working-tree side doesn't have: start at the change.
            let deleted = self.file.as_ref().is_some_and(|f| f.deleted);
            let at = if deleted {
                DiffPlace::FirstChange
            } else {
                DiffPlace::Line { line: pos.line as usize, column: pos.character, from_top }
            };
            self.refresh_diff(at, window, cx);
        }
        // The hidden side can't keep the keys.
        if had_focus {
            self.focus(window, cx);
        }
    }

    fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.editor.focus_handle(cx).is_focused(window)
            || self.diff.as_ref().is_some_and(|d| d.read(cx).editors.iter().any(|e| e.focus_handle(cx).is_focused(window)))
    }

    /// What takes the keys: the editor, or the diff's working-tree side.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.read(cx).editors[1].focus_handle(cx),
            _ => self.editor.focus_handle(cx),
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle(cx).focus(window, cx);
    }

    /// The cursor's line (0-based) and column, and how many rows below the
    /// top of the view its line is: in the diff pane, if shown, as ⌘D takes it.
    fn cursor_line(&self, window: &Window, cx: &App) -> (usize, u32, f64) {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.read(cx).cursor_line(window, cx),
            _ => {
                let state = self.editor.read(cx);
                let pos = state.cursor_position();
                // Rows, not lines: a soft-wrapped line above takes several.
                let row = state.display_map().buffer_line_to_display_row(pos.line as usize) as f64;
                let from_top = state.line_height().map_or(0.0, |lh| row + state.scroll_y_f64() / px_f64(lh));
                (pos.line as usize, pos.character, from_top)
            }
        }
    }

    /// Put the cursor on `line` (0-based) at `column`, that line `from_top`
    /// rows below the top of the view: in the diff pane, if shown.
    fn place<V: 'static>(&mut self, line: usize, column: u32, from_top: f64, window: &mut Window, cx: &mut Context<V>) {
        if self.showing_diff() {
            self.refresh_diff(DiffPlace::Line { line, column, from_top }, window, cx);
        } else {
            place_at(self.editor.clone(), line, column, from_top, window, cx, 0);
        }
    }

    fn title(&self) -> Option<&str> {
        let file = self.file.as_ref()?;
        Some(if self.showing_diff() { &file.diff_title } else { &file.title })
    }

    fn status(&self, cx: &App) -> Option<SharedString> {
        let file = self.file.as_ref()?;
        let status: SharedString = match &self.diff {
            Some(diff) if self.showing_diff() => diff.read(cx).status.clone(),
            _ => file.status().into(),
        };
        Some(if self.deleted { format!("{status} · deleted on disk").into() } else { status })
    }

    /// F7 / Shift+F7 within the shown file. False past its last (or before
    /// its first) change.
    fn change<V: 'static>(&mut self, down: bool, window: &mut Window, cx: &mut Context<V>) -> bool {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.update(cx, |d, cx| d.jump_to_change(down, window, cx)),
            _ => jump_to_change(&self.editor, &self.marks, down, window, cx),
        }
    }

    /// Put the cursor on the first or last change of the file just loaded.
    fn place_on_change(&mut self, first: bool, window: &mut Window, cx: &mut App) {
        if self.showing_diff() {
            return; // `load` placed the diff pane.
        }
        let lines = change_lines(&self.editor, &self.marks, cx);
        let row = if first { lines.first() } else { lines.last() };
        if let Some(&row) = row {
            place_line(&self.editor, row as u32, window, cx);
        }
    }

    fn vi(&mut self, cmd: ViScroll, window: &mut Window, cx: &mut App) {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.update(cx, |d, cx| d.vi(cmd, window, cx)),
            _ => vi_scroll(&self.editor, cmd, window, cx),
        }
    }

    fn word(&mut self, back: bool, big: bool, window: &mut Window, cx: &mut App) {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.update(cx, |d, cx| d.word(back, big, window, cx)),
            _ => word_motion(&self.editor, back, big, window, cx),
        }
    }

    fn vertical(&mut self, down: bool, window: &mut Window, cx: &mut App) {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.update(cx, |d, cx| d.vertical(down, window, cx)),
            _ => self.block.vertical(down, cx),
        }
    }

    fn line_edge(&mut self, end: bool, window: &mut Window, cx: &mut App) {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.update(cx, |d, cx| d.line_edge(end, window, cx)),
            _ => self.block.line_edge(end, cx),
        }
    }

    fn element(&self, cx: &App) -> AnyElement {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.clone().into_any_element(),
            _ => editor_element(&self.editor, true, cx).into_any_element(),
        }
    }
}

/// Put the cursor on `line` (0-based) at `column`, with the line `from_top`
/// rows below the top of the view. An editor that hasn't been drawn yet
/// doesn't know its line height, so retry for a few frames until it does.
fn place_at<V: 'static>(
    editor: Entity<EditorState>,
    line: usize,
    column: u32,
    from_top: f64,
    window: &mut Window,
    cx: &mut Context<V>,
    attempt: u32,
) {
    let Some(line_height) = editor.read(cx).line_height() else {
        if attempt < 30 {
            cx.on_next_frame(window, move |_, window, cx| place_at(editor, line, column, from_top, window, cx, attempt + 1));
        }
        return;
    };
    editor.update(cx, |state, cx| {
        let last = state.text().lines_len().saturating_sub(1);
        let line = line.min(last);
        // The cursor first: putting it there asks the editor to reveal it,
        // and the scroll set after this replaces that request.
        move_cursor(state, Position::new(line as u32, column), cx);
        // Rows, not lines: a soft-wrapped line above takes several.
        let row = state.display_map().buffer_line_to_display_row(line) as f64;
        let top = (row - from_top).max(0.0);
        state.set_scroll_y_f64(-top * px_f64(line_height), cx);
    });
}

/// Move the cursor to `pos` without taking the keyboard, which the editor's
/// `set_cursor_position` does.
fn move_cursor(state: &mut EditorState, pos: Position, cx: &mut Context<EditorState>) {
    let at = state.text().position_to_offset(&pos);
    state.set_selected_range(at..at, cx);
}

/// The diff of the shown file against its `HEAD` version `base`.
fn diff_page(file: &ViewerConfig, base: &str, text: String) -> DiffPage {
    let alignment = diff::align(base, &text);
    let mut status = format!("{} · \u{2212}{} +{}", file.language_display, alignment.removed, alignment.added);
    status.push_str(if file.lossy { " · UTF-8 (lossy)" } else { " · UTF-8" });
    if file.highlighting_off {
        status.push_str(" · highlighting off (large file)");
    }
    let old_label = if base.is_empty() && !text.is_empty() { "HEAD (no file)" } else { "HEAD" };
    let new_label = if file.deleted { "Working tree (deleted)" } else { "Working tree" };
    DiffPage {
        status,
        old_label: old_label.into(),
        new_label: new_label.into(),
        language: file.language,
        old_text: base.to_owned(),
        new_text: text,
        alignment,
    }
}

// ---------------------------------------------------------------------------
// Diff pane

/// What the diff pane shows for one file.
struct DiffPage {
    status: String,
    /// Headers above the two sides.
    old_label: String,
    new_label: String,
    /// Highlighter id; `None` is plain text.
    language: Option<&'static str>,
    old_text: String,
    new_text: String,
    alignment: diff::Alignment,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Removed,
    Added,
}

/// Paints the changed lines of one side, and the line with the cursor: the
/// editor's own current-line band would hide a changed line's colour, so the
/// diff turns it off and draws a darker band of that colour instead, or the
/// usual current-line colour on an unchanged line.
struct SideDecorations {
    side: diff::Side,
    kind: Kind,
    editor: WeakEntity<EditorState>,
}

impl Kind {
    /// The band behind a changed line, or with `strong`, behind the words
    /// that changed within it.
    fn color(self, strong: bool, theme: &Theme) -> Hsla {
        self.tint(if strong { 2 } else { 0 }, theme)
    }

    /// The changed line's band on the cursor's line: between the line's band
    /// and the changed words', so those still stand out.
    fn current_line_color(self, theme: &Theme) -> Hsla {
        self.tint(1, theme)
    }

    /// 0: a changed line, 1: the changed line with the cursor, 2: changed words.
    fn tint(self, level: usize, theme: &Theme) -> Hsla {
        let base = if self == Kind::Removed { theme.danger } else { theme.success };
        let alpha = if theme.is_dark() { [0.22, 0.30, 0.42] } else { [0.16, 0.23, 0.32] };
        base.alpha(alpha[level])
    }
}

impl LineDecorationProvider for SideDecorations {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let theme = cx.theme();
        let color = self.kind.color(false, theme);
        let cursor = self.editor.upgrade().map(|e| e.read(cx).cursor_position().line as usize);
        let first = self.side.changed.partition_point(|r| r.end <= rows.start);
        let mut out: Vec<_> = self.side.changed[first..]
            .iter()
            .take_while(|r| r.start < rows.end)
            .flat_map(|r| r.start.max(rows.start)..r.end.min(rows.end))
            .map(|row| {
                let color = if Some(row) == cursor { self.kind.current_line_color(theme) } else { color };
                LineDecoration::new(row).with_background(color)
            })
            .collect();
        if let Some(line) = cursor.filter(|l| rows.contains(l) && !out.iter().any(|d| d.row() == *l))
            && let Some(band) = theme.highlight_theme.style.editor_active_line
        {
            out.push(LineDecoration::new(line).with_background(band));
            out.sort_by_key(|d| d.row());
        }
        out
    }
}

/// Lay both sides of a diff out by display rows, read from each editor's
/// wrapping: soft-wrapped lines take more than one row. A side whose text
/// isn't wrapped yet (or still holds the previous file) counts one row a line.
fn diff_layout(alignment: &diff::Alignment, editors: &[Entity<EditorState>; 2], cx: &App) -> diff::Layout {
    let maps = [editors[0].read(cx).display_map(), editors[1].read(cx).display_map()];
    let rows = |side: usize, lines: usize| {
        let map = maps[side];
        let current = map.buffer_line_count() == lines && map.wrap_row_count() > 0;
        move |line: usize| if current { map.visible_wrap_row_count_for_buffer_line(line).max(1) } else { 1 }
    };
    alignment.layout(rows(0, alignment.old_lines), rows(1, alignment.new_lines))
}

/// The blank rows that keep one side of a diff level with the other, however
/// each wraps. The editor asks again when its own rows change; `DiffPane`
/// asks both sides again when either one's do.
struct RowPadding {
    alignment: Rc<diff::Alignment>,
    editors: [WeakEntity<EditorState>; 2],
    side: usize,
}

impl SpacerProvider for RowPadding {
    fn spacers(&self, lines: Range<usize>, cx: &App) -> Vec<Spacer> {
        let (Some(old), Some(new)) = (self.editors[0].upgrade(), self.editors[1].upgrade()) else {
            return Vec::new();
        };
        let layout = diff_layout(&self.alignment, &[old, new], cx);
        let pads = if self.side == 0 { layout.old } else { layout.new };
        let color = cx.theme().muted.alpha(0.5);
        pads.into_iter()
            .filter(|p| lines.contains(&p.line))
            .map(|p| {
                let s = if p.above { Spacer::above(p.line, p.rows) } else { Spacer::below(p.line, p.rows) };
                s.with_background(color)
            })
            .collect()
    }
}

/// The `HEAD` version on the left and the working tree on the right, kept
/// level and scrolled together.
struct DiffPane {
    /// Old (`HEAD`) on the left, new (working tree) on the right.
    editors: [Entity<EditorState>; 2],
    /// Changed-line bands of each side; their providers change with the file.
    decorations: [LineDecorationCollection; 2],
    /// The changed words within those lines, darker.
    inline: [RangeDecorationCollection; 2],
    blocks: [BlockCursor; 2],
    labels: [SharedString; 2],
    status: SharedString,
    /// Each side's changed lines and padding, to map lines to display rows.
    sides: [diff::Side; 2],
    /// The side whose scrolling the other follows.
    leader: usize,
    /// The shown file's diff: its runs, and the lines where each change starts.
    alignment: Rc<diff::Alignment>,
    /// Each side's display map version when last drawn. A change means its
    /// rows moved (new text, a rewrap), so both sides' padding is asked again.
    row_versions: Rc<std::cell::Cell<[usize; 2]>>,
    /// The shown file soft wraps (Markdown).
    wrap: bool,
    /// A scroll-sync recheck is scheduled for an upcoming frame.
    recheck_scheduled: bool,
    /// Each side's vertical offset when last seen, to tell real scrolls from
    /// other notifications (and from the offset we just copied in).
    last_y: [f64; 2],
    last_x: [f32; 2],
    _subscriptions: Vec<Subscription>,
}

impl DiffPane {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let old = new_editor(String::new(), None, window, cx);
        let new = new_editor(String::new(), None, window, cx);
        let decorations = [&old, &new].map(|editor| {
            let empty = Rc::new(SideDecorations { side: diff::Side::default(), kind: Kind::Added, editor: WeakEntity::new_invalid() });
            editor.update(cx, |state, cx| state.create_line_decorations_collection(empty, cx))
        });

        let inline = [&old, &new]
            .map(|editor| editor.update(cx, |state, cx| state.create_range_decorations_collection(Vec::new(), cx)));
        let blocks = [BlockCursor::new(&old, cx), BlockCursor::new(&new, cx)];
        let mut subscriptions = Vec::new();
        subscriptions.extend(BlockCursor::subscribe(&old, window, cx, |this: &mut Self| &mut this.blocks[0]));
        subscriptions.extend(BlockCursor::subscribe(&new, window, cx, |this: &mut Self| &mut this.blocks[1]));
        for i in 0..2 {
            let editor = [&old, &new][i];
            subscriptions.push(cx.observe_in(editor, window, move |this, _, window, cx| {
                this.on_editor_notified(i, window, cx);
            }));
        }

        Self {
            editors: [old, new],
            decorations,
            inline,
            blocks,
            labels: Default::default(),
            status: SharedString::default(),
            sides: Default::default(),
            leader: 1,
            alignment: Rc::new(diff::align("", "")),
            row_versions: Rc::default(),
            wrap: false,
            recheck_scheduled: false,
            last_y: [0.0; 2],
            last_x: [0.0; 2],
            _subscriptions: subscriptions,
        }
    }

    /// Put `page` in both editors and place it.
    fn show(&mut self, page: DiffPage, at: DiffPlace, window: &mut Window, cx: &mut Context<Self>) {
        let DiffPage { status, old_label, new_label, language, old_text, new_text, mut alignment } = page;
        self.labels = [old_label.into(), new_label.into()];
        self.status = status.into();
        let sides = [
            (old_text, std::mem::take(&mut alignment.old), Kind::Removed),
            (new_text, std::mem::take(&mut alignment.new), Kind::Added),
        ];
        self.alignment = Rc::new(alignment);
        let wrap = language::soft_wraps(language);
        self.wrap = wrap;
        for (i, (text, mut side, kind)) in sides.into_iter().enumerate() {
            let color = kind.color(true, cx.theme());
            let words: Vec<_> = std::mem::take(&mut side.inline)
                .into_iter()
                .map(|r| RangeDecoration::new(r).with_style(RangeDecorationStyle::Fill).with_color(color))
                .collect();
            self.sides[i] = side.clone();
            let provider = Rc::new(SideDecorations { side, kind, editor: self.editors[i].downgrade() });
            let padding = Rc::new(RowPadding {
                alignment: self.alignment.clone(),
                editors: [self.editors[0].downgrade(), self.editors[1].downgrade()],
                side: i,
            });
            self.editors[i].update(cx, |state, cx| {
                // An empty name is the editor's plain text.
                state.set_highlighter(language.unwrap_or(""), cx);
                state.set_soft_wrap(wrap, window, cx);
                state.set_value(text, window, cx);
                state.set_spacer_provider(Some(padding), cx);
            });
            self.blocks[i].text_replaced(cx);
            self.decorations[i].set_provider(provider, cx);
            // After `set_value`, so the ranges are offsets into the new text.
            self.inline[i].set(words, cx);
        }

        // `set_value` scrolls back to the top.
        self.last_y = [0.0; 2];
        self.last_x = [0.0; 2];
        self.place(at, window, cx, 0);
        cx.notify();
    }

    /// Scroll both sides and put the cursor as `at` says. The line height is
    /// only known after the first layout, so retry for a few frames until it is.
    fn place(&mut self, at: DiffPlace, window: &mut Window, cx: &mut Context<Self>, attempt: u32) {
        let Some(line_height) = self.editors[1].read(cx).line_height() else {
            if attempt < 30 {
                cx.on_next_frame(window, move |this, window, cx| this.place(at, window, cx, attempt + 1));
            }
            return;
        };
        let line_height = px_f64(line_height);
        let top = match at {
            DiffPlace::FirstChange | DiffPlace::LastChange => {
                let hunk_rows = diff_layout(&self.alignment, &self.editors, cx).hunk_rows;
                if hunk_rows.is_empty() {
                    return;
                }
                let hunk = if matches!(at, DiffPlace::LastChange) { hunk_rows.len() - 1 } else { 0 };
                // The cursor first: putting it there asks the editor to reveal it,
                // and the scroll set after this replaces that request.
                self.place_cursor(hunk, window, cx);
                hunk_rows[hunk].saturating_sub(LINE_CONTEXT_ABOVE as usize) as f64
            }
            DiffPlace::Line { line, column, from_top } => {
                self.leader = 1;
                let line = self.editors[1].update(cx, |state, cx| {
                    let line = line.min(state.text().lines_len().saturating_sub(1));
                    move_cursor(state, Position::new(line as u32, column), cx);
                    line
                });
                (self.row_of(1, line, cx) as f64 - from_top).max(0.0)
            }
        };
        for editor in &self.editors {
            editor.update(cx, |state, cx| state.set_scroll_y_f64(-top * line_height, cx));
        }
    }

    /// The display row where `line` of `side` starts. Wrapped, only the
    /// editor knows its rows; unwrapped, the alignment does, before any layout.
    fn row_of(&self, side: usize, line: usize, cx: &App) -> usize {
        if self.wrap {
            self.editors[side].read(cx).display_map().buffer_line_to_display_row(line)
        } else {
            self.sides[side].display_row(line)
        }
    }

    /// The line of `side` drawn on display `row`, or beside it for padding.
    fn line_at(&self, side: usize, row: usize, cx: &App) -> usize {
        if self.wrap {
            self.editors[side].read(cx).display_map().display_row_to_buffer_line(row)
        } else {
            self.sides[side].line_at_row(row)
        }
    }

    /// The working-tree line under the cursor of the focused side (the
    /// working tree's if neither), its column, and how many rows below the
    /// top of the view it is.
    fn cursor_line(&self, window: &Window, cx: &App) -> (usize, u32, f64) {
        let old_focused = self.editors[0].focus_handle(cx).is_focused(window);
        let side = if old_focused { 0 } else { 1 };
        let pos = self.editors[side].read(cx).cursor_position();
        let row = self.row_of(side, pos.line as usize, cx);
        let line = if side == 1 { pos.line as usize } else { self.line_at(1, row, cx) };
        let state = self.editors[1].read(cx);
        let from_top = state.line_height().map_or(0.0, |lh| row as f64 + state.scroll_y_f64() / px_f64(lh));
        (line, pos.character, from_top)
    }

    /// Keep the two sides scrolled together. The leader is the side that last
    /// got a scroll or click, or the focused side when it scrolls (keyboard).
    fn on_editor_notified(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_scroll(i, window, cx);
        self.schedule_recheck(window, cx);
    }

    /// Look at both sides again two frames from now. An editor scrolling
    /// itself (to reveal the cursor, or a deferred scroll) applies the new
    /// offset while laying out the next frame and doesn't notify afterwards,
    /// so the notification that started it still saw the old offset.
    fn schedule_recheck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.recheck_scheduled {
            return;
        }
        self.recheck_scheduled = true;
        cx.on_next_frame(window, |_, window, cx| {
            cx.on_next_frame(window, |this, window, cx| {
                this.recheck_scheduled = false;
                for i in 0..2 {
                    this.sync_scroll(i, window, cx);
                }
            });
        });
    }

    fn sync_scroll(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.editors[i].read(cx);
        let y = state.scroll_y_f64();
        let x = f32::from(state.scroll_offset().x);
        let y_moved = (y - self.last_y[i]).abs() >= 0.5;
        let x_moved = (x - self.last_x[i]).abs() >= 0.5;
        if !y_moved && !x_moved {
            return;
        }
        self.last_y[i] = y;
        self.last_x[i] = x;
        if i != self.leader {
            // Only a vertical move hands over the lead: a follower's horizontal
            // offset lags behind until its next layout, which isn't a scroll.
            if !y_moved || !self.editors[i].focus_handle(cx).is_focused(window) {
                return;
            }
            self.leader = i;
        }
        let other = 1 - i;
        self.last_y[other] = y;
        self.last_x[other] = x;
        let x = px(x);
        self.editors[other].update(cx, |state, cx| {
            // Vertical: immediately, so the next notification already reads the
            // new offset. Horizontal: applied at the next layout.
            state.scroll_by_y_f64(y - state.scroll_y_f64(), cx);
            state.set_scroll_offset(point(x, px(y as f32)), cx);
        });
    }

    /// Put the cursor at the start of change `hunk`, on the focused side (the
    /// working tree side if neither is focused). Keyboard movement then starts
    /// from the change on screen, not from wherever the cursor was.
    fn place_cursor(&mut self, hunk: usize, window: &mut Window, cx: &mut Context<Self>) {
        let side = self.editors.iter().position(|e| e.focus_handle(cx).is_focused(window)).unwrap_or(1);
        let (old_line, new_line) = self.alignment.hunk_lines[hunk];
        let line = if side == 0 { old_line } else { new_line };
        self.editors[side].update(cx, |state, cx| {
            let last = state.text().lines_len().saturating_sub(1);
            move_cursor(state, Position::new(line.min(last) as u32, 0), cx);
        });
    }

    /// Scroll both sides to the next or previous change, placed like the first
    /// one at launch. Changes are compared by the scroll offset they'd need,
    /// clamped to what the editor allows, so near the ends a change that
    /// wouldn't move the view is passed over instead of jumped to again.
    /// Returns false when there's no change further that way in this file.
    fn jump_to_change(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let hunk_rows = diff_layout(&self.alignment, &self.editors, cx).hunk_rows;
        let state = self.editors[1].read(cx);
        // Before the first layout, don't move on to another file either.
        let Some(line_height) = state.line_height() else { return true };
        let line_height = px_f64(line_height);
        let viewport = px_f64(state.input_bounds().size.height);
        let lowest = -(state.content_height_f64() - viewport).max(0.0);
        let current = state.scroll_y_f64();
        let offset_for = |row: &usize| {
            let top = row.saturating_sub(LINE_CONTEXT_ABOVE as usize) as f64;
            (-top * line_height).clamp(lowest, 0.0)
        };
        let offsets = hunk_rows.iter().map(offset_for).enumerate();
        let target = if forward {
            offsets.clone().find(|&(_, y)| y < current - 0.5)
        } else {
            offsets.rev().find(|&(_, y)| y > current + 0.5)
        };
        let Some((hunk, y)) = target else { return false };
        for (i, editor) in self.editors.iter().enumerate() {
            // Immediately, and recorded, so the scroll sync sees nothing to copy.
            self.last_y[i] = y;
            editor.update(cx, |state, cx| state.scroll_by_y_f64(y - state.scroll_y_f64(), cx));
        }
        // After the scroll, so the cursor is already in view and nothing moves.
        self.place_cursor(hunk, window, cx);
        true
    }

    fn focused(&self, window: &Window, cx: &App) -> Option<usize> {
        self.editors.iter().position(|e| e.focus_handle(cx).is_focused(window))
    }

    /// vi scrolling acts on the focused side; the other follows through the
    /// scroll sync, since a focused side that scrolls takes the lead.
    fn vi(&mut self, cmd: ViScroll, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.focused(window, cx) {
            vi_scroll(&self.editors[i].clone(), cmd, window, cx);
        }
    }

    fn word(&mut self, back: bool, big: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.focused(window, cx) {
            word_motion(&self.editors[i].clone(), back, big, window, cx);
        }
    }

    fn vertical(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.focused(window, cx) {
            self.blocks[i].vertical(down, cx);
        }
    }

    fn line_edge(&mut self, end: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.focused(window, cx) {
            self.blocks[i].line_edge(end, cx);
        }
    }

    /// Paints nothing. Each side wraps its text while it is laid out, without
    /// notifying, and then asks for its own padding, which depends on the other
    /// side's rows too. Painting comes after both are laid out, so look there
    /// for rows that moved, and if either side's did, ask both for their padding
    /// again. An unchanged answer leaves the rows (and the version) alone, so
    /// this settles within a frame or two.
    fn row_watch(&self) -> impl IntoElement {
        let editors = self.editors.clone();
        let seen = self.row_versions.clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                let now = [0, 1].map(|i| editors[i].read(cx).display_map().version());
                if now == seen.get() {
                    return;
                }
                seen.set(now);
                let editors = editors.clone();
                window.defer(cx, move |_, cx| {
                    for editor in &editors {
                        editor.update(cx, |state, cx| state.refresh_spacers(cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn pane(&self, i: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let view = cx.entity().downgrade();
        v_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .when(i == 1, |d| d.border_l_1().border_color(theme.border))
            // The editor claims wheel events for itself, so watch them in the
            // capture phase. Take the event's position, not hover state: the
            // mouse may already be over a pane at launch without having moved.
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let make_leader = move |position: Point<Pixels>, cx: &mut App| {
                            if bounds.contains(&position) {
                                let _ = view.update(cx, |this, _| this.leader = i);
                            }
                        };
                        let on_scroll = make_leader.clone();
                        window.on_mouse_event(move |e: &ScrollEvent, phase, _, cx| {
                            if phase.capture() {
                                on_scroll(e.position, cx);
                            }
                        });
                        window.on_mouse_event(move |e: &MouseDownEvent, phase, _, cx| {
                            if phase.capture() {
                                make_leader(e.position, cx);
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .bg(theme.title_bar)
                    .border_b_1()
                    .border_color(theme.border)
                    .child(self.labels[i].clone()),
            )
            .child(editor_element(&self.editors[i], false, cx))
    }
}

impl Render for DiffPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex().relative().flex_1().size_full().min_h_0().child(self.pane(0, cx)).child(self.pane(1, cx)).child(self.row_watch())
    }
}

// ---------------------------------------------------------------------------
// Directory view

/// `not a git repository` → `Not a git repository`.
fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Loads a file by its path relative to the directory. The loaders are
/// `Send + Sync` so the watcher can run them off the main thread.
pub type LoadFile = Arc<dyn Fn(&str) -> Result<ViewerConfig, String> + Send + Sync>;

/// A listing of the directory, as the window shows it.
pub struct Relisting {
    pub nodes: Vec<dir::Node>,
    /// Status bar text while no file is shown.
    pub status: String,
    /// It was cut off at `dir::MAX_FILES`.
    pub truncated: bool,
}

/// Lists the directory again.
pub type ReloadDir = Arc<dyn Fn() -> Result<Relisting, String> + Send + Sync>;

/// Lists the changed files under the directory, or says why it can't.
pub type LoadChanged = Arc<dyn Fn() -> Result<dir::Changed, String> + Send + Sync>;

pub struct DirConfig {
    /// Window title while no file is shown.
    pub title: String,
    /// Status bar text while no file is shown.
    pub status: String,
    /// The listed directory, canonical: the watcher's root.
    pub root: std::path::PathBuf,
    pub nodes: Vec<dir::Node>,
    /// The listing was cut off at `dir::MAX_FILES`.
    pub truncated: bool,
    pub load: LoadFile,
    pub reload: ReloadDir,
    pub changed: LoadChanged,
    /// A file to open at launch: `codey FILE`, or `--diff`.
    pub start: Option<Start>,
}

/// A file, already loaded, to open and select at launch.
pub struct Start {
    /// Relative to the directory, with `/` separators.
    pub path: String,
    pub file: ViewerConfig,
    /// Show it in the diff pane, at its first change.
    pub diff: bool,
}

/// Width the tree starts at.
const TREE_WIDTH: Pixels = px(260.);
/// Tree row metrics, after JetBrains' project tree: compact rows, small text
/// and a wide indent per level.
const TREE_ROW_HEIGHT: Pixels = px(24.);
const TREE_FONT_SIZE: Pixels = px(13.);
const TREE_INDENT: Pixels = px(19.);
const TREE_PADDING_LEFT: Pixels = px(12.);

/// The tree's two lists, in tab order.
const ALL_FILES: usize = 0;
const CHANGED_FILES: usize = 1;

/// A tree row for `node`; `expanded` says which directory paths start open.
fn tree_item(node: dir::Node, expanded: &dyn Fn(&str) -> bool) -> TreeItem {
    let open = expanded(&node.path);
    let children: Vec<TreeItem> = node.children.into_iter().map(|n| tree_item(n, expanded)).collect();
    TreeItem::new(node.path, node.name).children(children).expanded(open)
}

/// The row of the directory that holds row `ix`.
fn parent_row(tree: &TreeState, ix: usize) -> Option<usize> {
    let depth = tree.entry(ix)?.depth();
    (0..ix).rev().find(|&i| tree.entry(i).is_some_and(|e| e.depth() < depth))
}

fn row_count(tree: &TreeState) -> usize {
    (0..).find(|&i| tree.entry(i).is_none()).unwrap_or(0)
}

/// The file of the changed list after `open` (or before it, unless `down`)
/// that has changes to show, with what was read of it. The list is read again
/// first, as showing it does, so it's current. Files that can't be shown or
/// have no marks (binary, too large, or changed back since) are passed over.
fn next_changed_file(
    load_changed: &(dyn Fn() -> Result<dir::Changed, String> + Send + Sync),
    load: &(dyn Fn(&str) -> Result<ViewerConfig, String> + Send + Sync),
    open: Option<&str>,
    down: bool,
) -> Option<(String, ViewerConfig)> {
    let files = dir::file_paths(&load_changed().ok()?.nodes);
    let here = open.and_then(|open| files.iter().position(|f| f == open));
    let order: Vec<&String> = match (here, down) {
        (Some(i), true) => files[i + 1..].iter().collect(),
        (Some(i), false) => files[..i].iter().rev().collect(),
        (None, true) => files.iter().collect(),
        (None, false) => files.iter().rev().collect(),
    };
    order.into_iter().find_map(|path| {
        let config = load(path).ok()?;
        config.marks.as_ref().is_some_and(|m| !m.is_empty()).then(|| (path.clone(), config))
    })
}

pub struct DirView {
    /// One tree per list, so each keeps its own selection and open directories.
    trees: [Entity<TreeState>; 2],
    /// Which list is shown: `ALL_FILES` or `CHANGED_FILES`.
    mode: usize,
    /// The change letter of each changed file, shown in both lists. Read in
    /// the background when the window opens, then kept up to date by the
    /// watcher and by showing the changed list.
    marks: Rc<std::collections::HashMap<String, char>>,
    /// Shown in place of the changed list when it's empty or git failed.
    changed_note: Option<SharedString>,
    pane: FilePane,
    /// Relative path of the opened file, whether it could be shown or not.
    open: Option<SharedString>,
    /// Shown in place of the editor: a hint before a file is picked, or why
    /// the selected one can't be shown.
    message: Option<SharedString>,
    title: String,
    dir_status: SharedString,
    status: SharedString,
    load: LoadFile,
    reload: ReloadDir,
    load_changed: LoadChanged,
    /// The split between the tree and the file, to save the tree's width.
    split: Entity<ResizableState>,
    /// The tree's width at launch.
    tree_width: Pixels,
    /// The All list's files, in its order, for quick open.
    files: Rc<Vec<String>>,
    /// Files opened in this window, most recent first.
    recent: Vec<SharedString>,
    /// Where the cursor was in each file of `recent` when another replaced
    /// it, for Ctrl+Tab to come back to.
    left_at: std::collections::HashMap<SharedString, Place>,
    /// Where ⌘[ goes back to: the places jumps left, the last one last.
    back: Vec<Place>,
    /// Where ⌘] goes forward to, after ⌘[: the last one last.
    forward: Vec<Place>,
    quick_open: Option<QuickOpenPanel>,
    /// Reading the shown file's symbols, for the file `generation` given.
    symbols_reading: Option<(u64, Task<()>)>,
    /// The symbol the cursor is in, for the status bar (`impl Viewer › open`).
    breadcrumb: SharedString,
    /// The file generation and cursor line `breadcrumb` is for.
    breadcrumb_at: Option<(u64, u32)>,
    /// Every listed file's symbols, for ⇧⌘R and go to definition. Read on
    /// first use, then again on use after the watcher saw a change.
    index: Option<Arc<Index>>,
    /// The watcher saw a change since `index` was read.
    index_stale: bool,
    /// Reading the index in the background.
    index_reading: Option<Task<()>>,
    /// ⌘B, waiting for the index to be read.
    definition_wanted: Option<Lookup>,
    /// The last definitions found for a ⌘-hovered name, followed on ⌘-click.
    hovered: Option<(Lookup, Vec<usize>)>,
    /// The listed directory, canonical.
    root: std::path::PathBuf,
    /// Sorts what the watcher reports against what the window shows.
    classifier: watch::Classifier,
    /// Watches the directory while the window is open.
    _watch: Task<()>,
    /// Reading a file to show, in the background. A newer request replaces
    /// it, which drops (and so cancels) the older one: the last file asked
    /// for is the one shown.
    loading: Option<Task<()>>,
    /// Reading the changed list for ⌘0 (and R on it).
    changed_reading: Option<Task<()>>,
    /// Listing the directory again for R.
    relisting: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// How long the watcher waits after a change for more before acting, so a
/// save that writes in steps, or a checkout, is taken in once.
const WATCH_DEBOUNCE: Duration = Duration::from_millis(100);

/// What quick open's panel lists.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelKind {
    /// ⌘O.
    Files,
    /// ⌘R.
    Symbols,
    /// ⇧⌘R.
    Repository,
    /// Go to definition found more than one.
    Definitions,
}

/// A name to find the definitions of, and where it was asked for: the
/// definition there, if it is one, is passed over.
#[derive(Clone)]
struct Lookup {
    name: SharedString,
    path: SharedString,
    /// 0-based.
    line: u32,
}

/// Quick open (or Go to Symbol) while it is shown.
struct QuickOpenPanel {
    view: Entity<QuickOpen>,
    kind: PanelKind,
    /// Holds the panel, so focus leaving it can close it.
    focus: FocusHandle,
    /// Where the keyboard was before, to return it on Escape.
    return_focus: Option<FocusHandle>,
    _subscriptions: [Subscription; 2],
}

/// Files kept for quick open's empty field.
const MAX_RECENT: usize = 50;

/// Places kept for ⌘[ (and for ⌘]).
const MAX_HISTORY: usize = 100;

/// A place in a file to go back to: the cursor, and where its line was on screen.
#[derive(Clone, Debug)]
struct Place {
    path: SharedString,
    /// 0-based.
    line: usize,
    column: u32,
    /// Rows from the top of the view to the cursor's line.
    from_top: f64,
}

impl Place {
    /// Close enough to `other` not to keep both.
    fn same_as(&self, other: &Place) -> bool {
        self.path == other.path && self.line == other.line
    }
}

impl DirView {
    fn new(config: DirConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let DirConfig { title, status, root, nodes, truncated, load, reload, changed, start } = config;
        let message = if nodes.is_empty() { "No files" } else { "Select a file" };

        let files = Rc::new(dir::file_paths(&nodes));
        let mut classifier = watch::Classifier::new(root.clone());
        classifier.set_files(&files, truncated);
        let items: Vec<TreeItem> = nodes.into_iter().map(|n| tree_item(n, &|_| false)).collect();
        let all = cx.new(|cx| TreeState::new(cx).items(items));
        let changed_tree = cx.new(|cx| TreeState::new(cx));
        let trees = [all, changed_tree];
        let (pane, mut subscriptions) = FilePane::new(window, cx, |this: &mut Self| &mut this.pane);
        // The breadcrumb follows the cursor.
        subscriptions.push(cx.observe_in(&pane.editor, window, |this, _, _, cx| this.refresh_breadcrumb(cx)));
        // ⌘-hover underlines a name with a known definition; ⌘-click goes there.
        let view = cx.weak_entity();
        pane.editor.update(cx, |editor, _| {
            let lsp = editor.lsp_mut();
            lsp.definition_provider = Some(Rc::new(Definitions { view: view.clone() }));
            lsp.show_document = Some(Rc::new(move |_, window, cx| {
                // The editor is being updated: go once it is done.
                let view = view.clone();
                window.defer(cx, move |window, cx| {
                    let _ = view.update(cx, |view, cx| view.follow_hovered(window, cx));
                });
                true
            }));
        });
        // Arrow keys work immediately, starting from the first row.
        trees[ALL_FILES].update(cx, |tree, cx| tree.set_selected_index(Some(0), cx));

        let dir_status: SharedString = status.into();
        let split = cx.new(|_| ResizableState::default());
        // `open_dir_window` sets the saved width before building the view.
        let tree_width = saved_tree_width(cx);
        let mut view = Self {
            trees,
            mode: ALL_FILES,
            marks: Rc::default(),
            changed_note: None,
            pane,
            open: None,
            message: Some(message.into()),
            title,
            status: dir_status.clone(),
            dir_status,
            load,
            reload,
            load_changed: changed,
            split,
            tree_width,
            files,
            recent: Vec::new(),
            left_at: Default::default(),
            back: Vec::new(),
            forward: Vec::new(),
            quick_open: None,
            symbols_reading: None,
            breadcrumb: SharedString::default(),
            breadcrumb_at: None,
            index: None,
            index_stale: false,
            index_reading: None,
            definition_wanted: None,
            hovered: None,
            _watch: Self::watch(root.clone(), window, cx),
            loading: None,
            changed_reading: None,
            relisting: None,
            root,
            classifier,
            _subscriptions: subscriptions,
        };
        // `codey FILE` or `--diff`: the file shown (as a diff with `--diff`),
        // at its `--line` if any, selected in the tree and given the keys.
        let focus = match start {
            Some(Start { path, file, diff }) => {
                let line = file.initial_line;
                view.show_start(path.into(), Ok(file), line, diff, window, cx)
            }
            None => view.trees[ALL_FILES].focus_handle(cx),
        };
        window.defer(cx, move |window, cx| focus.focus(window, cx));
        view
    }

    /// Show a file asked for from outside (the command line, Finder):
    /// selected in the tree, at `line`, as a diff with `diff`. Returns what
    /// should get the keys.
    fn show_start(
        &mut self,
        id: SharedString,
        loaded: Result<ViewerConfig, String>,
        line: Option<u32>,
        diff: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.pane.diff_on = diff;
        let line = match &loaded {
            Ok(file) => line.map(|line| line.min(file.line_count.max(1) as u32)),
            Err(_) => None,
        };
        self.show_loaded(id.clone(), loaded, false, window, cx);
        self.select_in_tree(&id, cx);
        if let Some(line) = line {
            // In the diff pane too, if it's shown (a window brought back at launch).
            self.pane.place(line as usize - 1, 0, LINE_CONTEXT_ABOVE as f64, window, cx);
        }
        if self.message.is_some() { self.trees[self.mode].focus_handle(cx) } else { self.pane.focus_handle(cx) }
    }

    /// What the list of open windows keeps of this one: the open file, the
    /// cursor's 1-based line (with the window to ask), and whether the diff
    /// pane is on.
    fn session_place(&self, window: Option<&Window>, cx: &App) -> (Option<String>, Option<u32>, bool) {
        let file = self.open.as_ref().map(|f| f.to_string());
        let line = window.filter(|_| file.is_some()).map(|window| self.pane.cursor_line(window, cx).0 as u32 + 1);
        (file, line, self.pane.diff_on)
    }

    /// The app was asked for a file in this window's folder.
    fn show_request(&mut self, rel: &str, line: Option<u32>, diff: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.load_then(rel.to_string().into(), window, cx, move |view, id, loaded, window, cx| {
            view.record_jump(window, cx);
            let focus = view.show_start(id, loaded, line, diff, window, cx);
            focus.focus(window, cx);
        });
    }

    /// Read `id` in the background, then hand what was read to `then`, unless
    /// another file was asked for meanwhile.
    fn load_then(
        &mut self,
        id: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, SharedString, Result<ViewerConfig, String>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let load = self.load.clone();
        let path = id.to_string();
        self.loading = Some(cx.spawn_in(window, async move |this, cx| {
            let loaded = cx.background_spawn(async move { load(&path) }).await;
            let _ = this.update_in(cx, |view, window, cx| then(view, id, loaded, window, cx));
        }));
    }

    /// Select `id` in the shown list, expanding the directories above it.
    fn select_in_tree(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.trees[self.mode].update(cx, |tree, cx| {
            tree.reveal_item(id, ScrollStrategy::Center, cx);
            if let Some(ix) = tree.index_of(id) {
                tree.set_selected_index(Some(ix), cx);
            }
        });
    }

    /// Show one of the two lists and give it the keyboard. The changed list is
    /// read again every time it is shown, in the background: the list shown
    /// until then is the one the watcher keeps.
    fn set_mode(&mut self, mode: usize, window: &mut Window, cx: &mut Context<Self>) {
        if mode == CHANGED_FILES {
            let load_changed = self.load_changed.clone();
            self.changed_reading = Some(cx.spawn(async move |this, cx| {
                let changed = cx.background_spawn(async move { load_changed() }).await;
                let _ = this.update(cx, |view, cx| {
                    view.apply_changed(changed, false, cx);
                    view.select_open(CHANGED_FILES, cx);
                });
            }));
        }
        self.mode = mode;
        self.select_open(mode, cx);
        self.trees[mode].update(cx, |tree, cx| tree.focus(window, cx));
        cx.notify();
    }

    /// Keep the shown file selected where list `mode` has it.
    fn select_open(&mut self, mode: usize, cx: &mut Context<Self>) {
        if let Some(open) = self.open.clone() {
            self.trees[mode].update(cx, |tree, cx| {
                tree.reveal_item(&open, ScrollStrategy::Center, cx);
                if let Some(ix) = tree.index_of(&open) {
                    tree.set_selected_index(Some(ix), cx);
                }
            });
        }
    }

    /// Select row `ix` of the shown list and scroll it into view.
    fn select_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.trees[self.mode].update(cx, |tree, cx| {
            tree.set_selected_index(Some(ix), cx);
            tree.scroll_to_item(ix, ScrollStrategy::Center);
        });
    }

    /// Move the selection one row down or up, stopping at the last and first rows.
    fn move_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        self.trees[self.mode].update(cx, |tree, cx| {
            let Some(last) = row_count(tree).checked_sub(1) else { return };
            let ix = match tree.selected_index() {
                Some(ix) if down => (ix + 1).min(last),
                Some(ix) => ix.saturating_sub(1),
                None => 0,
            };
            tree.set_selected_index(Some(ix), cx);
            // Scroll only as far as it takes to show the row, as the tree's own keys do.
            tree.scroll_to_item(ix, if down { ScrollStrategy::Bottom } else { ScrollStrategy::Top });
        });
    }

    fn tree_down(&mut self, _: &TreeDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(true, cx);
    }

    fn tree_up(&mut self, _: &TreeUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(false, cx);
    }

    /// `o` / Enter: expand or collapse a directory; open a file and go to it.
    fn tree_open(&mut self, _: &TreeOpen, window: &mut Window, cx: &mut Context<Self>) {
        self.open_selected(true, window, cx);
    }

    /// `g o`: like `o`, but the tree keeps the keyboard.
    fn tree_preview(&mut self, _: &TreePreview, window: &mut Window, cx: &mut Context<Self>) {
        self.open_selected(false, window, cx);
    }

    fn open_selected(&mut self, go_to_file: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected_file(cx) {
            self.show_file(id, window, cx, move |view, window, cx| {
                // A file that can't be shown has no editor to go to.
                if go_to_file && view.message.is_none() {
                    view.pane.focus(window, cx);
                }
            });
            return;
        }
        let expanded = self.trees[self.mode].read(cx).selected_entry().map(|e| e.is_expanded());
        // The tree only expands and collapses through its own arrow-key actions.
        match expanded {
            Some(true) => window.dispatch_action(Box::new(SelectLeft), cx),
            Some(false) => window.dispatch_action(Box::new(SelectRight), cx),
            None => {}
        }
    }

    /// `p`: select the directory holding the selected row.
    fn tree_parent(&mut self, _: &TreeParent, _: &mut Window, cx: &mut Context<Self>) {
        let tree = self.trees[self.mode].read(cx);
        if let Some(parent) = tree.selected_index().and_then(|ix| parent_row(tree, ix)) {
            self.select_row(parent, cx);
        }
    }

    /// `x`: select the directory holding the selected row and collapse it.
    fn tree_close_parent(&mut self, _: &TreeCloseParent, window: &mut Window, cx: &mut Context<Self>) {
        let tree = self.trees[self.mode].read(cx);
        if let Some(parent) = tree.selected_index().and_then(|ix| parent_row(tree, ix)) {
            self.select_row(parent, cx);
            window.dispatch_action(Box::new(SelectLeft), cx);
        }
    }

    fn tree_first(&mut self, _: &TreeFirst, _: &mut Window, cx: &mut Context<Self>) {
        if row_count(self.trees[self.mode].read(cx)) > 0 {
            self.select_row(0, cx);
        }
    }

    fn tree_last(&mut self, _: &TreeLast, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(last) = row_count(self.trees[self.mode].read(cx)).checked_sub(1) {
            self.select_row(last, cx);
        }
    }

    /// `R`: read the shown list again, in the background. The all-files list
    /// keeps its open directories and its selection where they still exist.
    fn tree_refresh(&mut self, _: &TreeRefresh, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == CHANGED_FILES {
            return self.set_mode(CHANGED_FILES, window, cx);
        }
        let reload = self.reload.clone();
        self.relisting = Some(cx.spawn(async move |this, cx| {
            let listing = cx.background_spawn(async move { reload() }).await;
            let _ = this.update(cx, |view, cx| match listing {
                Ok(listing) => {
                    view.apply_listing(listing, cx);
                }
                Err(err) => {
                    view.status = format!("codey: {err}").into();
                    cx.notify();
                }
            });
        }));
    }

    /// Show the changed list `changed` read from git. With `keep` (the
    /// watcher), directories closed by hand stay closed and the selection
    /// stays on its file; otherwise every directory is open and the first row
    /// selected. Unchanged with `keep`, nothing happens.
    fn apply_changed(&mut self, changed: Result<dir::Changed, String>, keep: bool, cx: &mut Context<Self>) {
        let (nodes, marks, note) = match changed {
            Ok(changed) if changed.nodes.is_empty() => (Vec::new(), Default::default(), Some("No changes".to_string())),
            Ok(changed) => (changed.nodes, changed.marks, None),
            Err(err) => (Vec::new(), Default::default(), Some(capitalize(&err))),
        };
        let note = note.map(SharedString::from);
        if keep && *self.marks == marks && self.changed_note == note {
            return;
        }
        let (closed, selected) = if keep {
            let tree = self.trees[CHANGED_FILES].read(cx);
            let closed: std::collections::HashSet<SharedString> = (0..row_count(tree))
                .filter_map(|i| tree.entry(i))
                .filter(|e| e.is_folder() && !e.is_expanded())
                .map(|e| e.item().id.clone())
                .collect();
            (closed, tree.selected_entry().map(|e| e.item().id.clone()))
        } else {
            Default::default()
        };
        // Changed lists are short, so every directory starts open.
        let items: Vec<TreeItem> = nodes.into_iter().map(|n| tree_item(n, &|path| !closed.contains(path))).collect();
        self.marks = Rc::new(marks);
        self.changed_note = note;
        let open = self.open.clone();
        self.trees[CHANGED_FILES].update(cx, |tree, cx| {
            tree.set_items(items, cx);
            // The selected file, else the open one (it may have just come back).
            let ix = [selected, open].into_iter().flatten().find_map(|id| tree.index_of(&id)).unwrap_or(0);
            tree.set_selected_index(Some(ix), cx);
        });
        cx.notify();
    }

    /// Show `listing` in the All list, keeping its open directories and its
    /// selection where they still exist. False if it lists the same files.
    fn apply_listing(&mut self, listing: Relisting, cx: &mut Context<Self>) -> bool {
        let Relisting { nodes, status, truncated } = listing;
        let paths = dir::file_paths(&nodes);
        if paths == *self.files {
            return false;
        }
        self.classifier.set_files(&paths, truncated);
        let tree = self.trees[ALL_FILES].read(cx);
        let open: std::collections::HashSet<SharedString> = (0..row_count(tree))
            .filter_map(|i| tree.entry(i))
            .filter(|e| e.is_folder() && e.is_expanded())
            .map(|e| e.item().id.clone())
            .collect();
        let selected = tree.selected_entry().map(|e| e.item().id.clone());
        self.files = Rc::new(paths);
        let items: Vec<TreeItem> = nodes.into_iter().map(|n| tree_item(n, &|path| open.contains(path))).collect();
        self.trees[ALL_FILES].update(cx, |tree, cx| {
            tree.set_items(items, cx);
            let ix = selected.and_then(|id| tree.index_of(&id)).unwrap_or(0);
            tree.set_selected_index(Some(ix), cx);
        });
        // The status bar shows the file count only while no file is shown.
        let status: SharedString = status.into();
        if self.status == self.dir_status {
            self.status = status.clone();
        }
        self.dir_status = status;
        cx.notify();
        true
    }

    /// Watch the directory, and the git directory when outside it, and keep
    /// the window up to date: the open file, the All list, and the changed
    /// files with their letters. git and file reads run off the main thread.
    fn watch(root: std::path::PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            let git_root = root.clone();
            let (git_dir, ignored) = cx
                .background_spawn(async move {
                    let git_dir = git::git_dir(&git_root).ok();
                    let ignored = if git_dir.is_some() { git::ignored_dirs(&git_root).unwrap_or_default() } else { Vec::new() };
                    (git_dir, ignored)
                })
                .await;
            // Without a watcher the window works as before: R and ⌘0 refresh.
            let Ok((_watcher, mut events)) = watch::start(&root, git_dir.as_deref()) else { return };
            let in_git = git_dir.is_some();
            if this.update(cx, |view, _| view.classifier.set_git(git_dir, ignored)).is_err() {
                return;
            }
            // The change letters for the All list, off the main thread so a
            // large repository doesn't hold up the window. The watcher is already
            // running, so changes made meanwhile wait in `events`.
            if in_git {
                let Ok(load_changed) = this.update(cx, |view, _| view.load_changed.clone()) else { return };
                let changed = cx.background_spawn(async move { load_changed() }).await;
                if this.update(cx, |view, cx| view.apply_changed(changed, true, cx)).is_err() {
                    return;
                }
            }
            while let Some(first) = events.next().await {
                cx.background_executor().timer(WATCH_DEBOUNCE).await;
                let mut batches = vec![first];
                while let Ok(batch) = events.try_recv() {
                    batches.push(batch);
                }
                let Ok(effect) = this.update(cx, |view, _| view.classify(batches)) else { return };
                if effect.any() && Self::catch_up(&this, effect, cx).await.is_err() {
                    return; // The window is gone.
                }
            }
        })
    }

    fn classify(&mut self, batches: Vec<watch::Batch>) -> watch::Effect {
        let open = self.open.clone();
        let mut seen = std::collections::HashSet::new();
        let mut effect = watch::Effect::default();
        for batch in batches {
            let paths = match batch {
                watch::Batch::Rescan => {
                    self.index_stale = true;
                    return watch::Effect::ALL;
                }
                watch::Batch::Paths(paths) => paths,
            };
            for path in paths {
                if seen.insert(path.clone()) {
                    effect |= self.classifier.classify(&path, open.as_deref());
                }
            }
        }
        self.index_stale |= effect.any();
        effect
    }

    /// Bring what `effect` names up to date, reading in the background.
    async fn catch_up(this: &WeakEntity<Self>, effect: watch::Effect, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
        // Outside git there are no letters to keep up, only the list's note.
        let (load, reload, load_changed, open, changed_wanted) = this.update(cx, |view, _| {
            let wanted = view.mode == CHANGED_FILES || view.classifier.git_dir().is_some();
            (view.load.clone(), view.reload.clone(), view.load_changed.clone(), view.open.clone(), wanted)
        })?;
        if effect.tree {
            let listing = cx.background_spawn(async move { reload() }).await;
            // A failure keeps the old list; R says why.
            let changed = match listing {
                Ok(listing) => this.update(cx, |view, cx| view.apply_listing(listing, cx))?,
                Err(_) => true,
            };
            let git_dir = this.update(cx, |view, _| {
                view.classifier.settle(changed);
                view.classifier.git_dir().is_some().then(|| view.root.clone())
            })?;
            // Nothing new listed: maybe a new ignored directory, such as a
            // first build's `target/`. Learn it, so its files pass unseen.
            if let (false, Some(root)) = (changed, git_dir)
                && let Ok(ignored) = cx.background_spawn(async move { git::ignored_dirs(&root) }).await
            {
                this.update(cx, |view, _| view.classifier.set_ignored(ignored))?;
            }
        }
        if effect.changed && changed_wanted {
            let changed = cx.background_spawn(async move { load_changed() }).await;
            this.update(cx, |view, cx| view.apply_changed(changed, true, cx))?;
        }
        if let (true, Some(id)) = (effect.file, open) {
            let path = id.to_string();
            let loaded = cx.background_spawn(async move { load(&path) }).await;
            this.update_in(cx, |view, window, cx| view.reload_open(id, loaded, window, cx))?;
        }
        Ok(())
    }

    /// Show the open file `id` as read again from disk, if it is still open.
    /// A file that is gone keeps its text with a note in the status bar; one
    /// that can no longer be shown says why, as opening it would.
    fn reload_open(&mut self, id: SharedString, loaded: Result<ViewerConfig, String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.as_ref() != Some(&id) {
            return;
        }
        match loaded {
            Ok(config) if self.message.is_none() => {
                if !self.pane.reload(config, window, cx) {
                    return;
                }
            }
            Ok(config) => {
                self.message = None;
                self.pane.load(config, false, window, cx);
            }
            Err(_) if !self.root.join(id.as_ref()).exists() => {
                if self.message.is_some() || self.pane.deleted {
                    return;
                }
                self.pane.deleted = true;
            }
            Err(err) => {
                window.set_window_title(&self.title);
                self.status = self.dir_status.clone();
                self.message = Some(format!("{id}: {err}").into());
                return cx.notify();
            }
        }
        self.read_symbols(window, cx);
        self.refresh_breadcrumb(cx);
        self.show_file_title(window, cx);
        cx.notify();
    }

    fn show_all_files(&mut self, _: &ShowAllFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(ALL_FILES, window, cx);
    }

    /// Pressed again while the changed list is up, this refreshes it.
    fn show_changed_files(&mut self, _: &ShowChangedFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(CHANGED_FILES, window, cx);
    }

    /// The path of the selected row, if it is a file.
    fn selected_file(&self, cx: &App) -> Option<SharedString> {
        self.trees[self.mode].read(cx).selected_entry().filter(|e| !e.is_folder()).map(|e| e.item().id.clone())
    }

    /// Open the file at `id` (relative to the directory), unless it's already
    /// the one open, then run `then`. The file is read in the background.
    /// Moving the selection never opens a file; `o`, Enter, `g o` and a click do.
    fn show_file(
        &mut self,
        id: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.open.as_ref() == Some(&id) {
            // Asking for the shown file again drops a slower read of another.
            self.loading = None;
            return then(self, window, cx);
        }
        self.load_then(id, window, cx, move |view, id, loaded, window, cx| {
            view.record_jump(window, cx);
            view.show_loaded(id, loaded, false, window, cx);
            then(view, window, cx);
        });
    }

    /// Show a file `load` has read, or why it couldn't. The diff pane, if
    /// shown, goes to its first change, or its last with `at_last_change`.
    fn show_loaded(
        &mut self,
        id: SharedString,
        loaded: Result<ViewerConfig, String>,
        at_last_change: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(here) = self.here(window, cx).filter(|here| here.path != id) {
            self.left_at.insert(here.path.clone(), here);
        }
        match loaded {
            Ok(config) => {
                self.message = None;
                self.pane.load(config, at_last_change, window, cx);
                self.show_file_title(window, cx);
            }
            Err(err) => {
                window.set_window_title(&self.title);
                self.status = self.dir_status.clone();
                self.message = Some(format!("{id}: {err}").into());
            }
        }
        self.recent.retain(|path| *path != id);
        self.recent.insert(0, id.clone());
        self.recent.truncate(MAX_RECENT);
        let recent = &self.recent;
        self.left_at.retain(|path, _| recent.contains(path));
        self.open = Some(id);
        if self.message.is_none() {
            self.read_symbols(window, cx);
        }
        self.refresh_breadcrumb(cx);
        cx.notify();
    }

    /// The shown file's title and status, which change with ⌘D.
    fn show_file_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(title) = self.pane.title() {
            window.set_window_title(title);
        }
        if let Some(status) = self.pane.status(cx) {
            self.status = status;
        }
    }

    fn showing_file(&self) -> bool {
        self.open.is_some() && self.message.is_none()
    }

    fn toggle_diff(&mut self, _: &ToggleDiff, window: &mut Window, cx: &mut Context<Self>) {
        if self.showing_file() {
            self.pane.toggle(window, cx);
            self.show_file_title(window, cx);
            cx.notify();
        }
    }

    /// F7 / Shift+F7: the next or previous change in the open file, else the
    /// first change of the next changed file (or the last of the previous
    /// one). Also gives the file the keys, so the cursor shows where it went.
    fn change(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.showing_file() && self.pane.change(down, window, cx) {
            self.pane.focus(window, cx);
            return;
        }
        self.step_file(down, !down, window, cx);
    }

    /// Alt+F7 / Shift+Alt+F7: the next or previous changed file, at its first change.
    fn next_file(&mut self, _: &NextFile, window: &mut Window, cx: &mut Context<Self>) {
        self.step_file(true, false, window, cx);
    }

    fn previous_file(&mut self, _: &PreviousFile, window: &mut Window, cx: &mut Context<Self>) {
        self.step_file(false, false, window, cx);
    }

    /// Open the next (or previous) file of the changed list after the open
    /// one, at its first change or (`at_last_change`) its last.
    /// The search runs in the background, as a file load does.
    fn step_file(&mut self, down: bool, at_last_change: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (load, load_changed, open) = (self.load.clone(), self.load_changed.clone(), self.open.clone());
        self.loading = Some(cx.spawn_in(window, async move |this, cx| {
            let found = cx.background_spawn(async move { next_changed_file(&*load_changed, &*load, open.as_deref(), down) }).await;
            let Some((path, config)) = found else { return };
            let _ = this.update_in(cx, |view, window, cx| {
                let id = SharedString::from(path);
                view.record_jump(window, cx);
                view.show_loaded(id.clone(), Ok(config), at_last_change, window, cx);
                view.pane.place_on_change(!at_last_change, window, cx);
                view.select_in_tree(&id, cx);
                view.pane.focus(window, cx);
            });
        }));
    }

    /// Where the cursor is in the shown file, if one is shown.
    fn here(&self, window: &Window, cx: &App) -> Option<Place> {
        let path = self.open.clone().filter(|_| self.showing_file())?;
        let (line, column, from_top) = self.pane.cursor_line(window, cx);
        Some(Place { path, line, column, from_top })
    }

    /// About to jump elsewhere: keep where the cursor is for ⌘[. A new jump
    /// forgets the places ⌘[ left.
    fn record_jump(&mut self, window: &Window, cx: &App) {
        let Some(here) = self.here(window, cx) else { return };
        self.forward.clear();
        push_place(&mut self.back, here);
    }

    /// ⌘[ / ⌘]: go to the last place in `back` (or `forward`), keeping this
    /// one in the other, so the other key comes back here.
    fn navigate(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let here = self.here(window, cx);
        let (from, to) = if back { (&mut self.back, &mut self.forward) } else { (&mut self.forward, &mut self.back) };
        // A place the cursor is already at is no step at all.
        let place = loop {
            let Some(place) = from.pop() else { return };
            if !here.as_ref().is_some_and(|h| h.same_as(&place)) {
                break place;
            }
        };
        if let Some(here) = here {
            push_place(to, here);
        }
        self.close_quick_open(true, window, cx);
        if self.open.as_ref() == Some(&place.path) && self.showing_file() {
            self.loading = None;
            return self.arrive(place, window, cx);
        }
        self.load_then(place.path.clone(), window, cx, move |view, id, loaded, window, cx| {
            view.show_loaded(id.clone(), loaded, false, window, cx);
            view.select_in_tree(&id, cx);
            view.arrive(place, window, cx);
        });
    }

    /// Put the cursor at `place` in the shown file and give it the keys, or
    /// give them to the tree if the file couldn't be shown.
    fn arrive(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        if self.message.is_some() {
            self.trees[self.mode].update(cx, |tree, cx| tree.focus(window, cx));
            return;
        }
        self.pane.place(place.line, place.column, place.from_top, window, cx);
        self.pane.focus(window, cx);
    }

    fn navigate_back(&mut self, _: &NavigateBack, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(true, window, cx);
    }

    fn navigate_forward(&mut self, _: &NavigateForward, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(false, window, cx);
    }

    /// Open `path`, select it in the tree, and give it the keys (the tree
    /// keeps them if it can't be shown), as quick open's Enter does.
    /// With `place`, the cursor goes there.
    fn go_to_path(&mut self, path: SharedString, place: Option<Place>, window: &mut Window, cx: &mut Context<Self>) {
        // Keys typed while the file is read go where they went before quick open.
        self.close_quick_open(true, window, cx);
        self.show_file(path.clone(), window, cx, move |view, window, cx| {
            view.select_in_tree(&path, cx);
            if view.message.is_some() {
                view.trees[view.mode].update(cx, |tree, cx| tree.focus(window, cx));
                return;
            }
            if let Some(place) = place {
                view.pane.place(place.line, place.column, place.from_top, window, cx);
            }
            view.pane.focus(window, cx);
        });
    }

    /// Ctrl+Tab: the file opened before the shown one, so pressing it again
    /// comes back.
    fn last_file(&mut self, _: &LastFile, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.recent.iter().find(|path| Some(*path) != self.open.as_ref()).cloned() else { return };
        let place = self.left_at.get(&path).cloned();
        self.go_to_path(path, place, window, cx);
    }

    /// ⌘O: show quick open, or give it the keys again if it is shown.
    fn go_to_file(&mut self, _: &GoToFile, window: &mut Window, cx: &mut Context<Self>) {
        if self.refocus_panel(PanelKind::Files, window, cx) {
            return;
        }
        // The empty field lists the files opened before the shown one.
        let recent = self.recent.iter().filter(|path| Some(*path) != self.open.as_ref()).cloned().collect();
        let view = cx.new(|cx| QuickOpen::new(self.files.clone(), recent, window, cx));
        self.show_panel(view, PanelKind::Files, window, cx);
    }

    /// ⌘R: list the shown file's symbols, or give the list the keys again
    /// if it is shown. They are read when the file is shown; if that hasn't
    /// finished, the list fills in when it does.
    fn go_to_symbol(&mut self, _: &GoToSymbol, window: &mut Window, cx: &mut Context<Self>) {
        if !self.showing_file() || self.refocus_panel(PanelKind::Symbols, window, cx) {
            return;
        }
        let list = match self.symbol_language() {
            Err(why) => quick_open::Symbols::Unavailable(why),
            Ok(_) => match &self.pane.symbols {
                Some((g, found)) if *g == self.pane.generation => quick_open::Symbols::Ready(found.clone()),
                _ => {
                    self.read_symbols(window, cx);
                    quick_open::Symbols::Loading
                }
            },
        };
        let cursor_line = self.pane.editor.read(cx).cursor_position().line;
        let view = cx.new(|cx| QuickOpen::symbols(list, cursor_line, window, cx));
        self.show_panel(view, PanelKind::Symbols, window, cx);
    }

    /// ⇧⌘R: search the symbols of every listed file, or give the list the
    /// keys again if it is shown. Lists what was read before while reading
    /// again after a change.
    fn go_to_repository_symbol(&mut self, _: &GoToRepositorySymbol, window: &mut Window, cx: &mut Context<Self>) {
        if self.refocus_panel(PanelKind::Repository, window, cx) {
            return;
        }
        self.read_index(window, cx);
        let index = self.index.clone();
        let view = cx.new(|cx| QuickOpen::repository(index, window, cx));
        self.show_panel(view, PanelKind::Repository, window, cx);
    }

    /// ⌘B: go to the definition of the name at the editor's cursor, or list
    /// them if there are several.
    fn jump_to_definition(&mut self, _: &JumpToDefinition, window: &mut Window, cx: &mut Context<Self>) {
        // The name is at the editor's cursor, so the editor must have the keys.
        if !self.showing_file() || self.pane.showing_diff() || !self.pane.is_focused(window, cx) {
            return;
        }
        let editor = self.pane.editor.read(cx);
        let Some((lookup, _)) = self.lookup_at(editor.text(), editor.cursor()) else { return };
        self.read_index(window, cx);
        if self.index_reading.is_some() {
            // Show that it's coming; `index_read` finishes the job.
            let view = cx.new(|cx| QuickOpen::definitions(lookup.name.clone(), self.index.clone(), None, window, cx));
            self.show_panel(view, PanelKind::Definitions, window, cx);
            self.definition_wanted = Some(lookup);
        } else {
            let found = self.definitions_of(&lookup);
            self.show_definitions(lookup, found, window, cx);
        }
    }

    /// Go to the one definition found, or list them all (or say there are none).
    fn show_definitions(&mut self, lookup: Lookup, found: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.index.clone() else { return };
        if let [only] = found[..] {
            let hit = index.hit(only);
            return self.open_at(hit.path.to_string().into(), hit.symbol.line, window, cx);
        }
        let view = cx.new(|cx| QuickOpen::definitions(lookup.name, Some(index), Some(found), window, cx));
        self.show_panel(view, PanelKind::Definitions, window, cx);
    }

    /// The name at byte `offset` of `text`, the shown file's, to look up,
    /// with the columns (in characters) it spans.
    fn lookup_at(&self, text: &gpui_kit::base::input::Rope, offset: usize) -> Option<(Lookup, Range<u32>)> {
        let path = self.open.clone()?;
        let line = text.offset_to_position(offset).line;
        let start = text.position_to_offset(&Position::new(line, 0));
        let line_text = text.slice_line(line as usize).to_string();
        let range = index::identifier_at(&line_text, offset.saturating_sub(start))?;
        let from = line_text[..range.start].chars().count() as u32;
        let name = &line_text[range];
        let columns = from..from + name.chars().count() as u32;
        Some((Lookup { name: name.to_string().into(), path, line }, columns))
    }

    /// The symbols named `lookup.name`, those in its file first, leaving out
    /// the definition it was asked from.
    fn definitions_of(&self, lookup: &Lookup) -> Vec<usize> {
        let Some(index) = &self.index else { return Vec::new() };
        let mut found: Vec<usize> = index
            .named(&lookup.name)
            .into_iter()
            .filter(|&i| {
                let hit = index.hit(i);
                !(hit.path == lookup.path.as_ref() && hit.symbol.line == lookup.line)
            })
            .collect();
        found.sort_by_key(|&i| index.hit(i).path != lookup.path.as_ref());
        found
    }

    /// Read the index in the background, unless it is current or being read.
    fn read_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.index_reading.is_some() || (self.index.is_some() && !self.index_stale) {
            return;
        }
        self.index_stale = false;
        let old = self.index.clone();
        let root = self.root.clone();
        let files = self.files.as_ref().clone();
        self.index_reading = Some(cx.spawn_in(window, async move |this, cx| {
            let index = cx
                .background_spawn(async move {
                    let old = old.unwrap_or_default();
                    Arc::new(old.refresh(&root, &files))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| this.index_read(index, window, cx));
        }));
    }

    /// The index has been read: show it in the panel, and finish a ⌘B that
    /// waited for it.
    fn index_read(&mut self, index: Arc<Index>, window: &mut Window, cx: &mut Context<Self>) {
        self.index_reading = None;
        self.index = Some(index.clone());
        let Some(panel) = &self.quick_open else { return };
        match panel.kind {
            PanelKind::Repository => {
                let view = panel.view.clone();
                view.update(cx, |q, cx| q.set_index(index, None, window, cx));
            }
            PanelKind::Definitions => {
                let Some(lookup) = self.definition_wanted.take() else { return };
                let found = self.definitions_of(&lookup);
                if found.len() == 1 {
                    self.close_quick_open(true, window, cx);
                    return self.show_definitions(lookup, found, window, cx);
                }
                let view = panel.view.clone();
                view.update(cx, |q, cx| q.set_index(index, Some(found), window, cx));
            }
            _ => {}
        }
    }

    /// ⌘-click on an underlined name: go to the definitions found for it.
    fn follow_hovered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((lookup, found)) = self.hovered.take() else { return };
        self.close_quick_open(false, window, cx);
        self.show_definitions(lookup, found, window, cx);
    }

    /// Show `path` with the cursor on `line` (0-based), in the editor.
    fn open_at(&mut self, path: SharedString, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.close_quick_open(true, window, cx);
        if self.open.as_ref() == Some(&path) && self.showing_file() {
            self.record_jump(window, cx);
            // The symbol is in the editor: swap it back for the diff pane.
            if self.pane.showing_diff() {
                self.pane.toggle(window, cx);
                self.show_file_title(window, cx);
            }
            place_line(&self.pane.editor, line, window, cx);
            self.pane.focus(window, cx);
        } else {
            self.show_request(&path, Some(line + 1), false, window, cx);
        }
    }

    /// The language to read the shown file's symbols as, or why it has none.
    fn symbol_language(&self) -> Result<&'static str, SharedString> {
        let Some(file) = &self.pane.file else { return Err("No file".into()) };
        if file.highlighting_off {
            return Err("No symbols: the file is too large".into());
        }
        file.language
            .map(|lang| symbols::language_for(lang, self.open.as_deref().unwrap_or("")))
            .filter(|lang| symbols::supported(lang))
            .ok_or_else(|| format!("No symbols for {}", file.language_display).into())
    }

    /// Read the shown file's symbols in the background, for the breadcrumb
    /// and ⌘R, unless they are read or being read already. Called whenever
    /// a file is shown or read again.
    fn read_symbols(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let generation = self.pane.generation;
        let current = |g: Option<u64>| g == Some(generation);
        if current(self.pane.symbols.as_ref().map(|(g, _)| *g)) || current(self.symbols_reading.as_ref().map(|(g, _)| *g)) {
            return;
        }
        let Ok(lang) = self.symbol_language() else {
            self.symbols_reading = None;
            self.refresh_breadcrumb(cx);
            return;
        };
        let text = self.pane.editor.read(cx).text().to_string();
        let task = cx.spawn_in(window, async move |this, cx| {
            let found = cx.background_spawn(async move { symbols::extract(lang, &text).unwrap_or_default() }).await;
            let found = Rc::new(found);
            let _ = this.update_in(cx, |this, window, cx| {
                this.symbols_reading = None;
                // Another file, or this one read again, replaced it meanwhile.
                if this.pane.generation != generation {
                    return;
                }
                this.pane.symbols = Some((generation, found.clone()));
                if let Some(panel) = this.quick_open.as_ref().filter(|p| p.kind == PanelKind::Symbols) {
                    panel.view.update(cx, |q, cx| q.set_symbols(quick_open::Symbols::Ready(found), window, cx));
                }
                this.refresh_breadcrumb(cx);
            });
        });
        // Replacing an older read drops (cancels) it.
        self.symbols_reading = Some((generation, task));
    }

    /// Point the breadcrumb at the symbol the editor's cursor is in. Cheap
    /// unless the cursor changed lines.
    fn refresh_breadcrumb(&mut self, cx: &mut Context<Self>) {
        let line = self.pane.editor.read(cx).cursor_position().line;
        let key = (self.pane.generation, line);
        if self.breadcrumb_at == Some(key) {
            return;
        }
        let crumb: SharedString = match &self.pane.symbols {
            Some((g, found)) if *g == self.pane.generation && self.showing_file() => {
                self.breadcrumb_at = Some(key);
                symbols::at_line(found, line).map(|s| s.path().into()).unwrap_or_default()
            }
            // Not read yet: try again when they are.
            _ => {
                self.breadcrumb_at = None;
                SharedString::default()
            }
        };
        if crumb != self.breadcrumb {
            self.breadcrumb = crumb;
            cx.notify();
        }
    }

    /// If the panel is shown listing `kind`, give it the keys and return
    /// true. Another kind is closed.
    fn refocus_panel(&mut self, kind: PanelKind, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match &self.quick_open {
            Some(panel) if panel.kind == kind => {
                panel.view.focus_handle(cx).focus(window, cx);
                true
            }
            Some(_) => {
                // Keep where the keys were before the first panel.
                let return_focus = self.quick_open.as_ref().and_then(|p| p.return_focus.clone());
                self.close_quick_open(false, window, cx);
                if let Some(focus) = return_focus {
                    focus.focus(window, cx);
                }
                false
            }
            None => false,
        }
    }

    fn show_panel(&mut self, view: Entity<QuickOpen>, kind: PanelKind, window: &mut Window, cx: &mut Context<Self>) {
        let return_focus = window.focused(cx);
        let events = cx.subscribe_in(&view, window, |this, _, event: &quick_open::Event, window, cx| match event {
            quick_open::Event::Open(path) => this.go_to_path(path.clone(), None, window, cx),
            quick_open::Event::GoTo(line) => {
                this.close_quick_open(false, window, cx);
                this.record_jump(window, cx);
                // The symbol is in the editor: swap it back for the diff pane.
                if this.pane.showing_diff() {
                    this.pane.toggle(window, cx);
                    this.show_file_title(window, cx);
                }
                place_line(&this.pane.editor, *line, window, cx);
                this.pane.focus(window, cx);
            }
            quick_open::Event::OpenAt(path, line) => this.open_at(path.clone(), *line, window, cx),
            quick_open::Event::Dismiss => this.close_quick_open(true, window, cx),
        });
        // A click elsewhere, or a key that moves the keyboard (⌘1, F7), closes it.
        let focus = cx.focus_handle();
        let focus_out = cx.on_focus_out(&focus, window, |this, _, window, cx| this.close_quick_open(false, window, cx));
        view.focus_handle(cx).focus(window, cx);
        self.quick_open = Some(QuickOpenPanel { view, kind, focus, return_focus, _subscriptions: [events, focus_out] });
        cx.notify();
    }

    /// Hide quick open, giving the keys back to where they were with `restore`.
    fn close_quick_open(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.definition_wanted = None;
        let Some(panel) = self.quick_open.take() else { return };
        if restore {
            match panel.return_focus {
                Some(focus) => focus.focus(window, cx),
                None => self.trees[self.mode].update(cx, |tree, cx| tree.focus(window, cx)),
            }
        }
        cx.notify();
    }

    fn focus_file(&mut self, _: &FocusFile, window: &mut Window, cx: &mut Context<Self>) {
        if self.message.is_none() {
            self.pane.focus(window, cx);
        }
    }

    fn close_window(&mut self, _: &CloseWindow, window: &mut Window, _: &mut Context<Self>) {
        window.remove_window();
    }

    fn minimize(&mut self, _: &Minimize, window: &mut Window, _: &mut Context<Self>) {
        window.minimize_window();
    }

    fn zoom(&mut self, _: &Zoom, window: &mut Window, _: &mut Context<Self>) {
        window.zoom_window();
    }

    fn vi(&mut self, cmd: ViScroll, window: &mut Window, cx: &mut Context<Self>) {
        self.pane.vi(cmd, window, cx);
    }

    fn word(&mut self, back: bool, big: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.pane.word(back, big, window, cx);
    }

    fn vertical(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.pane.vertical(down, window, cx);
    }

    fn line_edge(&mut self, end: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.pane.line_edge(end, window, cx);
    }
}

impl Render for DirView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let marks = self.marks.clone();
        let view = cx.entity().downgrade();
        let rows = tree(&self.trees[self.mode], move |ix, entry, _, _, cx| {
            // The same box for both, so a file's name lines up with its sibling directories'.
            let marker = div().flex_none().size_4().flex().items_center().justify_center().when(entry.is_folder(), |d| {
                let icon = if entry.is_expanded() { IconName::ChevronDown } else { IconName::ChevronRight };
                d.child(Icon::new(icon).small().text_color(cx.theme().muted_foreground))
            });
            let letter = marks.get(entry.item().id.as_ref()).copied();
            let mark = letter.map(|mark| {
                div().flex_none().pr_2().text_xs().text_color(cx.theme().muted_foreground).child(mark.to_string())
            });
            // A deleted file is listed only to be looked at: dimmed and struck through.
            let gone = letter == Some('D');
            let name = div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(gone, |d| d.line_through().text_color(cx.theme().muted_foreground))
                .child(entry.item().label.clone());
            let row = ListItem::new(ix).h(TREE_ROW_HEIGHT).py_0().pl(TREE_PADDING_LEFT + TREE_INDENT * entry.depth() as f32).child(
                h_flex()
                    .gap_1p5()
                    .text_size(TREE_FONT_SIZE)
                    .child(marker)
                    .child(name)
                    .children(mark),
            );
            if entry.is_folder() {
                return row;
            }
            // Clicking a file opens it. The tree itself selects the row and keeps the keyboard.
            let (view, id) = (view.clone(), entry.item().id.clone());
            row.on_click(move |_, window, cx| {
                let _ = view.update(cx, |this, cx| this.show_file(id.clone(), window, cx, |_, _, _| {}));
            })
        })
        .scroll_bounce(false);

        // Two equal halves across the panel, the shown one underlined.
        let tabs = TabBar::new("tree-mode")
            .underline()
            .w_full()
            .small()
            .selected_index(self.mode)
            .on_click(cx.listener(|this, mode: &usize, window, cx| this.set_mode(*mode, window, cx)))
            .child(Tab::new().label("All").flex_1())
            .child(Tab::new().label("Changed").flex_1());
        // The tree is drawn even when a note stands in for an empty list: it holds
        // the keyboard focus, and keys reach this view only through a drawn element.
        let note = self.changed_note.clone().filter(|_| self.mode == CHANGED_FILES).map(|note| {
            div().flex_none().p_3().text_sm().text_color(theme.muted_foreground).child(note)
        });
        let list = v_flex().size_full().children(note).child(div().flex_1().min_h_0().child(rows));

        let file = match &self.message {
            Some(message) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(message.clone())
                .into_any_element(),
            None => self.pane.element(cx),
        };

        // Quick open floats over the top of the window, centred, with a 16 px
        // margin when the window is narrower than the panel.
        let quick_open = self.quick_open.as_ref().map(|panel| {
            div().absolute().top(px(60.)).left_0().right_0().flex().justify_center().px_4().child(
                div()
                    .w_full()
                    .max_w(quick_open::PANEL_WIDTH)
                    .track_focus(&panel.focus)
                    .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_quick_open(false, window, cx)))
                    .child(panel.view.clone()),
            )
        });

        v_flex()
            .size_full()
            .relative()
            .on_action(cx.listener(Self::close_window))
            .on_action(cx.listener(Self::minimize))
            .on_action(cx.listener(Self::zoom))
            .on_action(cx.listener(Self::go_to_file))
            .on_action(cx.listener(Self::go_to_symbol))
            .on_action(cx.listener(Self::go_to_repository_symbol))
            .on_action(cx.listener(Self::jump_to_definition))
            .on_action(cx.listener(Self::navigate_back))
            .on_action(cx.listener(Self::navigate_forward))
            .on_action(cx.listener(Self::last_file))
            .on_action(cx.listener(Self::show_all_files))
            .on_action(cx.listener(Self::show_changed_files))
            .on_action(cx.listener(Self::focus_file))
            .on_action(cx.listener(Self::tree_down))
            .on_action(cx.listener(Self::tree_up))
            .on_action(cx.listener(Self::tree_open))
            .on_action(cx.listener(Self::tree_preview))
            .on_action(cx.listener(Self::tree_parent))
            .on_action(cx.listener(Self::tree_close_parent))
            .on_action(cx.listener(Self::tree_first))
            .on_action(cx.listener(Self::tree_last))
            .on_action(cx.listener(Self::tree_refresh))
            .on_action(cx.listener(Self::toggle_diff))
            .on_action(cx.listener(Self::next_file))
            .on_action(cx.listener(Self::previous_file))
            .on_action(cx.listener(|this, _: &ScrollLineDown, w, cx| this.vi(ViScroll::Line { down: true }, w, cx)))
            .on_action(cx.listener(|this, _: &ScrollLineUp, w, cx| this.vi(ViScroll::Line { down: false }, w, cx)))
            .on_action(cx.listener(|this, _: &HalfPageDown, w, cx| this.vi(ViScroll::HalfPage { down: true }, w, cx)))
            .on_action(cx.listener(|this, _: &HalfPageUp, w, cx| this.vi(ViScroll::HalfPage { down: false }, w, cx)))
            .on_action(cx.listener(|this, _: &WordForward, w, cx| this.word(false, false, w, cx)))
            .on_action(cx.listener(|this, _: &BigWordForward, w, cx| this.word(false, true, w, cx)))
            .on_action(cx.listener(|this, _: &WordBackward, w, cx| this.word(true, false, w, cx)))
            .on_action(cx.listener(|this, _: &BigWordBackward, w, cx| this.word(true, true, w, cx)))
            .on_action(cx.listener(|this, _: &CursorDown, w, cx| this.vertical(true, w, cx)))
            .on_action(cx.listener(|this, _: &CursorUp, w, cx| this.vertical(false, w, cx)))
            .on_action(cx.listener(|this, _: &LineStart, w, cx| this.line_edge(false, w, cx)))
            .on_action(cx.listener(|this, _: &LineEnd, w, cx| this.line_edge(true, w, cx)))
            .on_action(cx.listener(|this, _: &NextChange, w, cx| this.change(true, w, cx)))
            .on_action(cx.listener(|this, _: &PreviousChange, w, cx| this.change(false, w, cx)))
            .child(
                div().flex_1().min_h_0().w_full().child(
                    h_resizable("dir-split")
                        .with_state(&self.split)
                        .child(
                            resizable_panel()
                                .size(self.tree_width)
                                .size_range(px(state::TREE_MIN)..px(state::TREE_MAX))
                                .fixed()
                                .child(
                                    v_flex()
                                        .size_full()
                                        .bg(theme.sidebar)
                                        .child(div().flex_none().p_1().child(tabs))
                                        .child(div().flex_1().min_h_0().child(list)),
                                ),
                        )
                        .child(resizable_panel().child(v_flex().size_full().child(file))),
                ),
            )
            .child({
                let bar = StatusBar::new().left(div().flex_none().text_xs().child(self.status.clone()));
                // The editor's cursor isn't the diff pane's, so the breadcrumb
                // shows with the editor only.
                if self.breadcrumb.is_empty() || self.pane.showing_diff() {
                    bar
                } else {
                    bar.right(div().min_w_0().truncate().text_xs().child(self.breadcrumb.clone()))
                }
            })
            .children(quick_open)
    }
}

/// Finds the definitions of a ⌘-hovered name in the index, by name alone,
/// for the editor's underline and ⌘-click.
struct Definitions {
    view: WeakEntity<DirView>,
}

impl gpui_kit::base::input::DefinitionProvider for Definitions {
    fn definitions(
        &self,
        text: &gpui_kit::base::input::Rope,
        offset: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<lsp_types::LocationLink>>> {
        // The editor is being updated: read it only through `text`.
        let link = self.view.update(cx, |view, cx| {
            view.read_index(window, cx);
            let (lookup, columns) = view.lookup_at(text, offset)?;
            let found = view.definitions_of(&lookup);
            if found.is_empty() {
                return None;
            }
            // Where the name is, for the underline.
            let line = lookup.line;
            let range = lsp_types::Range::new(Position::new(line, columns.start), Position::new(line, columns.end));
            view.hovered = Some((lookup, found));
            // The editor hands this to `show_document`, which goes to `hovered`.
            Some(lsp_types::LocationLink {
                origin_selection_range: Some(range),
                target_uri: "codey:definition".parse().ok()?,
                target_range: lsp_types::Range::default(),
                target_selection_range: lsp_types::Range::default(),
            })
        });
        Task::ready(Ok(link.ok().flatten().into_iter().collect()))
    }
}
