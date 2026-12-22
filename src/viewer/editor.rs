//! What the code editors share: `new_editor`, change marks and F7 within a
//! file, placing a line, vi scrolling and word motions, fonts and theme.

use super::*;

/// Lines kept visible above the target when jumping to a line.
pub(super) const LINE_CONTEXT_ABOVE: u32 = 3;

/// A read-only editor state with codey's settings.
pub(super) fn new_editor<V>(text: String, language: Option<&'static str>, window: &mut Window, cx: &mut Context<V>) -> Entity<EditorState> {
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
        // Before the editor element installs gpui-component's own.
        state.set_highlighter_factory(highlight::highlighter_factory(), cx);
        if let Some(lang) = language {
            state = state.language(lang);
        }
        state.default_value(text)
    })
}

/// Replace an editor's text, soft wrapped or not. Every text after an
/// editor's first goes through here.
///
/// An editor that was never drawn (hidden behind the diff pane) takes new
/// text without updating its wrap map, though turning on soft wrap fills that
/// map. The old text's lines then stayed in it, and drawing the ones past the
/// end of a shorter text panicked. So such an editor's map is prepared first,
/// while it still matches the old text; from then on it follows each change.
/// Wrap is off meanwhile, so the old text isn't wrapped again for nothing.
pub(super) fn replace_text(
    state: &mut EditorState,
    text: impl Into<SharedString>,
    wrap: bool,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) {
    // No line height means never drawn. The first text has no old lines.
    if state.line_height().is_none() && state.text().len() > 0 {
        state.set_soft_wrap(false, window, cx);
        // The width is unused without wrap; the first draw sets the font.
        state.prewrap(window.text_style().font(), window.rem_size(), px(0.), cx);
    }
    state.set_value(text.into(), window, cx);
    // After the text: before it, wrapping would go over the old one.
    state.set_soft_wrap(wrap, window, cx);
}

/// Width of the change marks' strip in the gutter, in px.
const CHANGE_MARK_WIDTH: f32 = 4.;

/// Space between the gutter and the text, in px (the editor's default is 6).
pub(super) const GUTTER_GAP: f32 = 10.;

/// The changes against `HEAD`, marked in an editor's gutter and on its
/// scrollbar track. The strip appears with the first file that has marks
/// (one in git) and then stays, so the text doesn't shift between files.
#[derive(Default)]
pub(super) struct ChangeMarks {
    shown: Option<(GutterDecorationCollection, OverviewRulerDecorationCollection)>,
    /// Where each change starts, in byte offsets, for F7 / Shift+F7.
    starts: Vec<usize>,
}

impl ChangeMarks {
    pub(super) fn show(&mut self, editor: &Entity<EditorState>, marks: Option<&[diff::Mark]>, cx: &mut App) {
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
                    (state.create_gutter_decorations_collection(gutter, cx), state.create_overview_ruler_decorations_collection(ruler, cx))
                }));
            }
        }
    }
}

/// The 0-based line each change starts on. The empty line after a final
/// newline can't hold the cursor, so a removal at the end of the text is on
/// the line above.
pub(super) fn change_lines(editor: &Entity<EditorState>, marks: &ChangeMarks, cx: &App) -> Vec<usize> {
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
pub(super) fn jump_to_change(editor: &Entity<EditorState>, marks: &ChangeMarks, down: bool, window: &mut Window, cx: &mut App) -> bool {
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
pub(super) fn push_place(history: &mut Vec<Place>, place: Place) {
    if history.last().is_some_and(|last| last.same_as(&place)) {
        history.pop();
    }
    history.push(place);
    if history.len() > MAX_HISTORY {
        history.remove(0);
    }
}

/// A pixel length as the `f64` the editor's scroll offsets use.
pub(super) fn px_f64(px: Pixels) -> f64 {
    f64::from(f32::from(px))
}

/// Put the cursor on `row` (0-based), placed near the top like a `--line`
/// target.
pub(super) fn place_line(editor: &Entity<EditorState>, row: u32, window: &mut Window, cx: &mut App) {
    let Some(line_height) = editor.read(cx).line_height() else {
        return;
    };
    editor.update(cx, |state, cx| {
        state.set_cursor_position(Position::new(row, 0), window, cx);
        // Rows, not lines: a soft-wrapped line above takes several.
        let shown = state.display_map().buffer_line_to_display_row(row as usize);
        let top = shown.saturating_sub(LINE_CONTEXT_ABOVE as usize) as f64;
        state.set_scroll_y_f64(-top * px_f64(line_height), cx);
    });
}

/// A vi scroll command.
#[derive(Clone, Copy)]
pub(super) enum ViScroll {
    /// ctrl-e / ctrl-y: the view moves by one line; the cursor stays, unless
    /// that would leave it off screen, when it moves to the top or bottom line.
    Line { down: bool },
    /// ctrl-d / ctrl-u: the view and the cursor move by half a page.
    HalfPage { down: bool },
}

/// Apply a vi scroll command to `editor`.
pub(super) fn vi_scroll(editor: &Entity<EditorState>, cmd: ViScroll, window: &mut Window, cx: &mut App) {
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
pub(super) fn word_motion(editor: &Entity<EditorState>, back: bool, big: bool, window: &mut Window, cx: &mut App) {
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

/// The matches of n and N's pattern in one editor, filled in gold.
/// Found the first time a search needs them, and forgotten when the text is
/// replaced, so opening a file never scans it.
pub(super) struct SearchMatches {
    shown: RangeDecorationCollection,
    found: Option<(vi::Pattern, Rc<Vec<Range<usize>>>)>,
}

impl SearchMatches {
    pub(super) fn new(editor: &Entity<EditorState>, cx: &mut App) -> Self {
        let shown = editor.update(cx, |state, cx| state.create_range_decorations_collection(Vec::new(), cx));
        Self { shown, found: None }
    }

    /// Hide the matches (Escape, or new text). The next search finds them again.
    pub(super) fn clear(&mut self, cx: &mut App) {
        if self.found.take().is_some() {
            self.shown.clear(cx);
        }
    }

    /// Matches are filled in gold.
    pub(super) fn shown(&self) -> bool {
        self.found.is_some()
    }

    /// The matches of `pattern` in `editor`'s text, shown.
    fn of(&mut self, editor: &Entity<EditorState>, pattern: &vi::Pattern, cx: &mut App) -> Rc<Vec<Range<usize>>> {
        if let Some((p, matches)) = &self.found
            && p == pattern
        {
            return matches.clone();
        }
        let matches = Rc::new(vi::find_all(&editor.read(cx).text().to_string(), pattern));
        // Gold, as ⇧⌘F marks its matches.
        let color = cx.theme().warning.opacity(0.35);
        let fills = matches.iter().map(|r| RangeDecoration::new(r.clone()).with_style(RangeDecorationStyle::Fill).with_color(color));
        self.shown.set(fills.collect(), cx);
        self.found = Some((pattern.clone(), matches.clone()));
        matches
    }
}

/// vi `n` (`forward`) or `N`: put the cursor on the start of the next or
/// previous match of `pattern` after or before the byte offset `at`, wrapping
/// around the ends of the text. False, doing nothing, without matches.
pub(super) fn search_step(
    editor: &Entity<EditorState>,
    matches: &mut SearchMatches,
    pattern: &vi::Pattern,
    at: usize,
    forward: bool,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let all = matches.of(editor, pattern, cx);
    let Some(ix) = vi::step_match(&all, at, forward) else { return false };
    let matched = all[ix].clone();
    let pos = editor.read(cx).text().offset_to_position(matched.start);
    editor.update(cx, |state, cx| state.set_cursor_position(pos, window, cx));
    reveal_sideways(editor.clone(), matched, window, 0);
    true
}

/// The editor scrolls sideways to the cursor only on a line it has laid out,
/// so a jump to a line off screen scrolls it into view but can leave the
/// match off to the left or right. Once the line is drawn, put the cursor on
/// the match's end and then back on its start, each scrolling sideways (and
/// nowhere else, the line being in view) just enough to show it, so the whole
/// match is in view. Stops if something else moves the cursor meanwhile.
fn reveal_sideways(editor: Entity<EditorState>, matched: Range<usize>, window: &mut Window, frame: u32) {
    window.on_next_frame(move |window, cx| {
        let at = editor.read(cx).cursor();
        match frame {
            // The first frame applies the scroll; the next lays out the line.
            0 if at == matched.start => reveal_sideways(editor, matched, window, 1),
            1 if at == matched.start => {
                let end = matched.end;
                editor.update(cx, |state, cx| state.set_selected_range(end..end, cx));
                reveal_sideways(editor, matched, window, 2);
            }
            // The block cursor may have stepped back off a line end.
            2 if at <= matched.end => {
                let start = matched.start;
                editor.update(cx, |state, cx| state.set_selected_range(start..start, cx));
            }
            _ => {}
        }
    });
}

/// vi `*` / `#`: the keyword under the cursor (or the first after it on the
/// line) as a whole-word, case-sensitive pattern, and the byte offset of its
/// start to search from.
pub(super) fn keyword_pattern(editor: &Entity<EditorState>, cx: &App) -> Option<(vi::Pattern, usize)> {
    let state = editor.read(cx);
    let text = state.text();
    let at = state.cursor();
    let line = text.offset_to_position(at).line as usize;
    let start = text.line_start_offset(line);
    let line_text = text.slice_line(line).to_string();
    let keyword = vi::keyword_at(&line_text, at - start)?;
    let pattern = vi::Pattern { text: line_text[keyword.clone()].to_string(), whole_word: true, ignore_case: false };
    Some((pattern, start + keyword.start))
}

/// Preferred code font, used when installed: JetBrains Mono without ligatures.
const PREFERRED_FONT: &str = "JetBrains Mono NL";

/// Preferred font for everything but code (tree, tabs, find box, headers,
/// status bar), used when installed.
const PREFERRED_UI_FONT: &str = "Inter";

/// The font family the code editors use.
pub(super) struct CodeFont(pub(super) SharedString);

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
pub(super) fn set_editor_background(cx: &mut App) {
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
pub(super) fn editor_background(theme: &Theme) -> Hsla {
    theme.highlight_theme.style.editor_background.unwrap_or(theme.background)
}

/// tree-sitter-cpp's highlight query only covers what C++ adds to C: upstream
/// expects it to be used after tree-sitter-c's query (see the grammar's
/// `tree-sitter.json`), but gpui-component registers it alone, so C++ files get
/// no comments, strings, numbers or most keywords. Register the two together.
/// The C++ query goes last because later captures win.
pub(super) fn fix_cpp_highlights() {
    use gpui_kit::component::highlighter::LanguageRegistry;
    let registry = LanguageRegistry::singleton();
    let (Some(c), Some(mut cpp)) = (registry.language("c"), registry.language("cpp")) else {
        return;
    };
    cpp.highlights = format!("{}\n{}", c.highlights, cpp.highlights).into();
    registry.register("cpp", &cpp);
}

/// Use the preferred code and UI fonts where the system has them, else the theme's.
pub(super) fn pick_fonts(cx: &mut App) {
    let code = if font_installed(PREFERRED_FONT, cx) { PREFERRED_FONT.into() } else { cx.theme().mono_font_family.clone() };
    cx.set_global(CodeFont(code));
    if font_installed(PREFERRED_UI_FONT, cx) {
        Theme::global_mut(cx).font_family = PREFERRED_UI_FONT.into();
    }
}
