//! The app: `run`, the registry of open windows, saving window frames and
//! the session, requests from outside, and opening a directory's window.

use super::*;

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
pub(super) fn saved_tree_width(cx: &App) -> Pixels {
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
    // Before GPUI starts any thread.
    #[cfg(unix)]
    let handed = if mode == Mode::App { crate::restart::take() } else { Vec::new() };
    #[cfg(unix)]
    let (restart_tx, mut restarts) = futures::channel::mpsc::unbounded::<()>();
    #[cfg(unix)]
    if mode == Mode::App
        && let Err(err) = crate::restart::listen(move || _ = restart_tx.unbounded_send(()))
    {
        eprintln!("codey: can't listen for restarts: {err}");
    }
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
                #[cfg(unix)]
                cx.update(|cx| adopt_terminals(handed, cx));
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
            #[cfg(unix)]
            cx.spawn(async move |cx| {
                while restarts.next().await.is_some() {
                    cx.update(restart);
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

/// SIGUSR1, from `scripts/bundle.sh --install`: save the windows as when
/// quitting, then become the binary now installed, handing it the
/// terminals' shells (see `restart.rs`). Returns only if that fails.
#[cfg(unix)]
fn restart(cx: &mut App) {
    save_memory(cx);
    save_session(cx);
    let Some(windows) = cx.try_global::<Windows>() else { return };
    let terminals: Vec<_> =
        windows.open.iter().filter_map(|w| w.view.read_with(cx, |view, cx| view.terminal_handoff(cx)).ok().flatten()).collect();
    cx.global_mut::<Windows>().quitting = true;
    let err = crate::restart::exec(&terminals);
    cx.global_mut::<Windows>().quitting = false;
    eprintln!("codey: can't restart: {err}");
}

/// Give each window brought back after a restart the terminal it had.
/// A terminal whose window didn't come back is hung up.
#[cfg(unix)]
fn adopt_terminals(handed: Vec<crate::restart::Terminal>, cx: &mut App) {
    for t in handed {
        let window = cx.global::<Windows>().open.iter().find(|w| w.root == t.dir).map(|w| (w.handle, w.view.clone()));
        let adopted = window.is_some_and(|(handle, view)| {
            handle.update(cx, |_, window, cx| view.update(cx, |view, cx| view.adopt_terminal(&t, window, cx))).is_ok_and(|r| r.is_ok())
        });
        if !adopted {
            crate::restart::abandon(&t);
        }
    }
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
    let existing = cx.update(|cx| cx.global::<Windows>().open.iter().find(|w| w.root == request.dir).map(|w| (w.handle, w.view.clone())));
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
                Err(open::OpenError::File(..)) => {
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
fn open_dir_window(config: DirConfig, frame: Option<state::Frame>, hidden: bool, cx: &mut App) -> anyhow::Result<AnyWindowHandle> {
    let title = config.title.clone();
    let (kind, window_size) = match &config.start {
        Some(Start { diff: true, .. }) => ("diff", DIFF_WINDOW),
        _ => ("dir", DIR_WINDOW),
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
    if others > 0
        && !own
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
        titlebar: Some(TitlebarOptions { title: Some(title.into()), ..Default::default() }),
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
    cx.global_mut::<Windows>().open.push(OpenWindow { id: handle.window_id(), handle, root, kind, frame, tree, view: view.downgrade() });
    save_session(cx);
    Ok(handle)
}
