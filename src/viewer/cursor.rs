//! The block cursor and the canvases painted over an editor: wrap marks
//! and the tab block.

use super::*;

/// A block cursor. The editor only draws a thin caret, so the character under
/// it is drawn inverted (caret colour behind, background colour as ink). The
/// thin caret is the same colour and sits at the block's left edge, so it
/// disappears into it. At the end of a line there is no character to invert
/// and the thin caret shows alone. A tab is several cells wide, so, as in vi,
/// its block is one cell at the tab's last column, drawn by `tab_block`.
/// Shown only while the editor has focus, like the caret.
pub(super) struct BlockCursor {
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
    pub(super) fn new(editor: &Entity<EditorState>, cx: &mut App) -> Self {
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
    pub(super) fn text_replaced(&mut self, cx: &mut App) {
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
    pub(super) fn vertical(&mut self, down: bool, cx: &mut App) {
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
    pub(super) fn line_edge(&mut self, end: bool, cx: &mut App) {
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
    pub(super) fn subscribe<V: 'static>(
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
pub(super) fn previous_char(text: &gpui_kit::base::input::Rope, at: usize) -> Option<(usize, char)> {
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
pub(super) fn code_font(cx: &App) -> SharedString {
    cx.try_global::<CodeFont>().map_or_else(|| cx.theme().mono_font_family.clone(), |f| f.0.clone())
}

/// The `Editor` element as codey shows it, with the block cursor's cell drawn
/// over it when the cursor rests on a tab. Without `current_line` the editor
/// draws no band behind the cursor's line (the diff draws its own).
pub(super) fn editor_element(state: &Entity<EditorState>, current_line: bool, cx: &App) -> Div {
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
