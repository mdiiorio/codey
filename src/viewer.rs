//! The GPUI window: one read-only code editor plus a status bar, or two side
//! by side for a diff.

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme, Theme,
    input::{
        Editor, EditorState, LineDecoration, LineDecorationProvider, Position, Spacer, SpacerProvider, TabSize,
    },
    status_bar::StatusBar,
    h_flex, v_flex,
};
use gpui_kit::*;
use gpui_kit::prelude::FluentBuilder as _;

use crate::diff;

actions!(codey, [CloseWindow, Quit, NextChange, PreviousChange]);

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
    let title = config.title.clone();
    launch(title, size(px(1000.), px(720.)), move |window, cx| CodeyView::new(config, window, cx));
}

/// Open a diff window and block until it closes.
pub fn run_diff(config: DiffConfig) {
    let title = config.title.clone();
    launch(title, size(px(1400.), px(800.)), move |window, cx| DiffView::new(config, window, cx));
}

fn launch<V: Render + 'static>(
    title: String,
    window_size: Size<Pixels>,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
) {
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        bind_keys(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        // Closing the only window ends the process (macOS keeps apps alive otherwise).
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);

        let bounds = Bounds::centered(None, window_size, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(400.), px(300.))),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = gpui_kit::open_window(options, cx, |window, cx| {
            Theme::sync_system_appearance(Some(window), cx);
            cx.new(|cx| build(window, cx))
        });
        if let Err(err) = result {
            eprintln!("codey: failed to open window: {err}");
            std::process::exit(1);
        }
    });
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("f7", NextChange, None),
        KeyBinding::new("shift-f7", PreviousChange, None),
    ]);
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
            .tab_size(TabSize { tab_size: 4, hard_tabs: false });
        if let Some(lang) = language {
            state = state.language(lang);
        }
        state.default_value(text)
    })
}

/// The `Editor` element as codey shows it.
fn editor_element(state: &Entity<EditorState>, cx: &App) -> Editor {
    let theme = cx.theme();
    Editor::new(state)
        .readonly(true)
        .bordered(false)
        .p_0()
        .flex_1()
        .h(relative(1.))
        .font_family(theme.mono_font_family.clone())
        .text_size(theme.mono_font_size)
}

pub struct CodeyView {
    editor: Entity<EditorState>,
    status: SharedString,
}

impl CodeyView {
    fn new(config: ViewerConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let ViewerConfig { text, language, language_display, line_count, lossy, highlighting_off, initial_line, .. } =
            config;

        let editor = new_editor(text, language, window, cx);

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
        v_flex()
            .size_full()
            .on_action(cx.listener(Self::close_window))
            .child(editor_element(&self.editor, cx))
            .child(StatusBar::new().left(div().text_xs().child(self.status.clone())))
    }
}

// ---------------------------------------------------------------------------
// Diff view

pub struct DiffConfig {
    pub title: String,
    pub status: String,
    /// Header above each side.
    pub old_label: String,
    pub new_label: String,
    /// Highlighter id; `None` is plain text.
    pub language: Option<&'static str>,
    pub old_text: String,
    pub new_text: String,
    pub alignment: diff::Alignment,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Removed,
    Added,
}

/// Paints the changed lines of one side and supplies its padding.
struct SideDecorations {
    side: diff::Side,
    kind: Kind,
}

impl LineDecorationProvider for SideDecorations {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let theme = cx.theme();
        let base = if self.kind == Kind::Removed { theme.danger } else { theme.success };
        let color = base.alpha(if theme.is_dark() { 0.22 } else { 0.16 });
        let first = self.side.changed.partition_point(|r| r.end <= rows.start);
        self.side.changed[first..]
            .iter()
            .take_while(|r| r.start < rows.end)
            .flat_map(|r| r.start.max(rows.start)..r.end.min(rows.end))
            .map(|row| LineDecoration::new(row).with_background(color))
            .collect()
    }
}

impl SpacerProvider for SideDecorations {
    fn spacers(&self, lines: Range<usize>, cx: &App) -> Vec<Spacer> {
        let color = cx.theme().muted.alpha(0.5);
        self.side
            .pads
            .iter()
            .filter(|p| lines.contains(&p.line))
            .map(|p| {
                let s = if p.above { Spacer::above(p.line, p.rows) } else { Spacer::below(p.line, p.rows) };
                s.with_background(color)
            })
            .collect()
    }
}

pub struct DiffView {
    /// Old (`HEAD`) on the left, new (working tree) on the right.
    editors: [Entity<EditorState>; 2],
    labels: [SharedString; 2],
    status: SharedString,
    /// The side whose scrolling the other follows.
    leader: usize,
    /// Display row where each change starts, from `diff::Alignment`.
    hunk_rows: Vec<usize>,
    /// Each side's vertical offset when last seen, to tell real scrolls from
    /// other notifications (and from the offset we just copied in).
    last_y: [f64; 2],
    last_x: [f32; 2],
    _subscriptions: Vec<Subscription>,
}

impl DiffView {
    fn new(config: DiffConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let DiffConfig { status, old_label, new_label, language, old_text, new_text, alignment, .. } = config;
        let hunk_rows = alignment.hunk_rows.clone();

        let old = new_editor(old_text, language, window, cx);
        let new = new_editor(new_text, language, window, cx);
        for (editor, side, kind) in [(&old, alignment.old, Kind::Removed), (&new, alignment.new, Kind::Added)] {
            let provider = Rc::new(SideDecorations { side, kind });
            editor.update(cx, |state, cx| {
                state.create_line_decorations_collection(provider.clone(), cx);
                state.set_spacer_provider(Some(provider), cx);
            });
        }

        let mut subscriptions = Vec::new();
        for i in 0..2 {
            let editor = [&old, &new][i];
            subscriptions.push(cx.observe_in(editor, window, move |this, _, window, cx| {
                this.on_editor_notified(i, window, cx);
            }));
        }

        // Focus the working-tree side so selection, copy and find work immediately.
        let focus = new.focus_handle(cx);
        window.defer(cx, move |window, cx| focus.focus(window, cx));

        if let Some(&row) = hunk_rows.first() {
            Self::scroll_to_row([old.clone(), new.clone()], row, window, cx, 0);
        }

        Self {
            editors: [old, new],
            labels: [old_label.into(), new_label.into()],
            status: status.into(),
            leader: 1,
            hunk_rows,
            last_y: [0.0; 2],
            last_x: [0.0; 2],
            _subscriptions: subscriptions,
        }
    }

    /// Keep the two sides scrolled together. The leader is the side that last
    /// got a scroll or click, or the focused side when it scrolls (keyboard).
    fn on_editor_notified(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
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

    /// Scroll both sides so `row` (0-based display row) is near the top. The
    /// line height is only known after the first layout, so retry for a few
    /// frames until it is.
    fn scroll_to_row(
        editors: [Entity<EditorState>; 2],
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
        attempt: u32,
    ) {
        let Some(line_height) = editors[1].read(cx).line_height() else {
            if attempt < 30 {
                cx.on_next_frame(window, move |_, window, cx| {
                    Self::scroll_to_row(editors, row, window, cx, attempt + 1);
                });
            }
            return;
        };
        let top = row.saturating_sub(LINE_CONTEXT_ABOVE as usize) as f64;
        let y = -top * f64::from(f32::from(line_height));
        for editor in &editors {
            editor.update(cx, |state, cx| state.set_scroll_y_f64(y, cx));
        }
    }

    fn next_change(&mut self, _: &NextChange, _: &mut Window, cx: &mut Context<Self>) {
        self.jump_to_change(true, cx);
    }

    fn previous_change(&mut self, _: &PreviousChange, _: &mut Window, cx: &mut Context<Self>) {
        self.jump_to_change(false, cx);
    }

    /// Scroll both sides to the next or previous change, placed like the first
    /// one at launch. Changes are compared by the scroll offset they'd need,
    /// clamped to what the editor allows, so near the ends a change that
    /// wouldn't move the view is passed over instead of jumped to again.
    fn jump_to_change(&mut self, forward: bool, cx: &mut Context<Self>) {
        let state = self.editors[1].read(cx);
        let Some(line_height) = state.line_height() else { return };
        let line_height = f64::from(f32::from(line_height));
        let viewport = f64::from(f32::from(state.input_bounds().size.height));
        let lowest = -(state.content_height_f64() - viewport).max(0.0);
        let current = state.scroll_y_f64();
        let offset_for = |row: &usize| {
            let top = row.saturating_sub(LINE_CONTEXT_ABOVE as usize) as f64;
            (-top * line_height).clamp(lowest, 0.0)
        };
        let target = if forward {
            self.hunk_rows.iter().map(offset_for).find(|&y| y < current - 0.5)
        } else {
            self.hunk_rows.iter().rev().map(offset_for).find(|&y| y > current + 0.5)
        };
        let Some(y) = target else { return };
        for (i, editor) in self.editors.iter().enumerate() {
            // Immediately, and recorded, so the scroll sync sees nothing to copy.
            self.last_y[i] = y;
            editor.update(cx, |state, cx| state.scroll_by_y_f64(y - state.scroll_y_f64(), cx));
        }
    }

    fn close_window(&mut self, _: &CloseWindow, window: &mut Window, _: &mut Context<Self>) {
        window.remove_window();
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
            .child(editor_element(&self.editors[i], cx))
    }
}

impl Render for DiffView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .on_action(cx.listener(Self::close_window))
            .on_action(cx.listener(Self::next_change))
            .on_action(cx.listener(Self::previous_change))
            .child(h_flex().flex_1().min_h_0().w_full().child(self.pane(0, cx)).child(self.pane(1, cx)))
            .child(StatusBar::new().left(div().text_xs().child(self.status.clone())))
    }
}
