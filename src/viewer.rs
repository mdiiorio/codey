//! The GPUI window: one read-only code editor plus a status bar.

use gpui_kit::component::{
    ActiveTheme, Theme,
    input::{Editor, EditorState, Position, TabSize},
    status_bar::StatusBar,
    v_flex,
};
use gpui_kit::*;

actions!(codey, [CloseWindow, Quit]);

/// Lines kept visible above the target when jumping to a line.
const LINE_CONTEXT_ABOVE: u32 = 3;

pub struct ViewerConfig {
    pub title: String,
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
}

/// Open the window and block until it closes.
pub fn run(config: ViewerConfig) {
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        bind_keys(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        // Closing the only window ends the process (macOS keeps apps alive otherwise).
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);

        let bounds = Bounds::centered(None, size(px(1000.), px(720.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(400.), px(300.))),
            titlebar: Some(TitlebarOptions {
                title: Some(config.title.clone().into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = gpui_kit::open_window(options, cx, |window, cx| {
            Theme::sync_system_appearance(Some(window), cx);
            cx.new(|cx| CodeyView::new(config, window, cx))
        });
        if let Err(err) = result {
            eprintln!("codey: failed to open window: {err}");
            std::process::exit(1);
        }
    });
}

fn bind_keys(cx: &mut App) {
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-w", CloseWindow, None),
        KeyBinding::new("ctrl-q", Quit, None),
        KeyBinding::new("alt-f4", CloseWindow, None),
    ]);
}

pub struct CodeyView {
    editor: Entity<EditorState>,
    status: SharedString,
}

impl CodeyView {
    fn new(config: ViewerConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let ViewerConfig { text, language, language_display, line_count, lossy, highlighting_off, initial_line, .. } =
            config;

        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(false)
                .folding(false)
                .tab_size(TabSize { tab_size: 4, hard_tabs: false });
            if let Some(lang) = language {
                state = state.language(lang);
            }
            state.default_value(text)
        });

        let mut status = format!(
            "{language_display} · {line_count} {}",
            if line_count == 1 { "line" } else { "lines" }
        );
        status.push_str(if lossy { " · UTF-8 (lossy)" } else { " · UTF-8" });
        if highlighting_off {
            status.push_str(" · highlighting off (large file)");
        }

        // Focus the editor so selection, copy and find work immediately.
        let focus = editor.focus_handle(cx);
        window.defer(cx, move |window, cx| focus.focus(window, cx));

        if let Some(line) = initial_line {
            let last = line_count.max(1) as u32;
            Self::scroll_to_line(editor.clone(), line.min(last), window, cx, 0);
        }

        Self { editor, status: status.into() }
    }

    /// Put the cursor on `line` (1-based) and scroll it near the top.
    /// The line height is only known after the first layout, so retry for a
    /// few frames until it is.
    fn scroll_to_line(
        editor: Entity<EditorState>,
        line: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
        attempt: u32,
    ) {
        let line_height = editor.read(cx).line_height();
        let Some(line_height) = line_height else {
            if attempt < 30 {
                cx.on_next_frame(window, move |_, window, cx| {
                    Self::scroll_to_line(editor, line, window, cx, attempt + 1);
                });
            }
            return;
        };
        let row = line - 1;
        editor.update(cx, |state, cx| {
            state.set_cursor_position(Position::new(row, 0), window, cx);
            let top = row.saturating_sub(LINE_CONTEXT_ABOVE) as f64;
            state.set_scroll_y_f64(-top * f64::from(f32::from(line_height)), cx);
        });
    }

    fn close_window(&mut self, _: &CloseWindow, window: &mut Window, _: &mut Context<Self>) {
        window.remove_window();
    }
}

impl Render for CodeyView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .size_full()
            .on_action(cx.listener(Self::close_window))
            .child(
                Editor::new(&self.editor)
                    .readonly(true)
                    .bordered(false)
                    .p_0()
                    .flex_1()
                    .h(relative(1.))
                    .font_family(theme.mono_font_family.clone())
                    .text_size(theme.mono_font_size),
            )
            .child(StatusBar::new().left(div().text_xs().child(self.status.clone())))
    }
}
