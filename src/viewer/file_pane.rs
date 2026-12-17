//! `FilePane`: one file in a read-only editor, or its diff in its place.

use super::*;

/// Where the diff pane puts the cursor and the view when it shows a file.
#[derive(Clone, Copy)]
pub(super) enum DiffPlace {
    FirstChange,
    LastChange,
    /// The working-tree side's cursor on `line` (0-based) at `column`, with
    /// that line `from_top` rows below the top of the view, as it was in the
    /// editor.
    Line {
        line: usize,
        column: u32,
        from_top: f64,
    },
}

/// The right side of the window: the file's editor or, while ⌘D has it on
/// and the file has a `HEAD` version, the diff pane in its place.
pub(super) struct FilePane {
    pub(super) editor: Entity<EditorState>,
    marks: ChangeMarks,
    block: BlockCursor,
    search: SearchMatches,
    /// What n and N look for, and whether n goes forward (`*`, find) or
    /// back (`#`). Kept across files, as in vi.
    vi_search: Option<(vi::Pattern, bool)>,
    /// Find's query when `*` or `#` last set `vi_search`: a different one
    /// since means find was used after them, and n and N follow it instead.
    find_seen: String,
    /// Find was opened with `/`: Enter in its field searches as vi does.
    slash_find: bool,
    /// Made the first time it is shown.
    diff: Option<Entity<DiffPane>>,
    /// ⌘D's toggle. It stays on as other files are opened.
    pub(super) diff_on: bool,
    /// The shown file, with its text moved into the editor.
    pub(super) file: Option<ViewerConfig>,
    /// Counts the files shown, so the diff pane knows when it's out of date.
    pub(super) generation: u64,
    diff_generation: u64,
    /// The shown file is gone from disk; its last text stays.
    pub(super) deleted: bool,
    /// The shown file's symbols, read on the first ⌘R, with the `generation`
    /// they were read for.
    pub(super) symbols: Option<(u64, Rc<Vec<Symbol>>)>,
}

impl FilePane {
    pub(super) fn new<V: 'static>(
        window: &mut Window,
        cx: &mut Context<V>,
        this: impl Fn(&mut V) -> &mut FilePane + Copy + 'static,
    ) -> (Self, Vec<Subscription>) {
        let editor = new_editor(String::new(), None, window, cx);
        let block = BlockCursor::new(&editor, cx);
        let search = SearchMatches::new(&editor, cx);
        let subscriptions = BlockCursor::subscribe(&editor, window, cx, move |view: &mut V| &mut this(view).block);
        let pane = Self {
            editor,
            marks: ChangeMarks::default(),
            block,
            search,
            vi_search: None,
            find_seen: String::new(),
            slash_find: false,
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

    pub(super) fn showing_diff(&self) -> bool {
        self.diff_on && self.has_diff()
    }

    /// Show `config`: in the editor, and in the diff pane too while that is
    /// shown, at its first change (or its last, with `at_last_change`).
    pub(super) fn load<V: 'static>(&mut self, mut config: ViewerConfig, at_last_change: bool, window: &mut Window, cx: &mut Context<V>) {
        let text = std::mem::take(&mut config.text);
        self.editor.update(cx, |state, cx| {
            // An empty name is the editor's plain text.
            state.set_highlighter(config.language.unwrap_or(""), cx);
            state.set_value(text, window, cx);
            // After the text, here and wherever wrap is set: turned on before
            // it, in an editor hidden behind the diff pane, the wrap map kept
            // the old text's lines and drawing the editor later panicked.
            state.set_soft_wrap(language::soft_wraps(config.language), window, cx);
        });
        self.block.text_replaced(cx);
        self.search.clear(cx);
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
    pub(super) fn reload<V: 'static>(&mut self, mut config: ViewerConfig, window: &mut Window, cx: &mut Context<V>) -> bool {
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
                }
                state.set_value(text, window, cx);
                if new_language {
                    state.set_soft_wrap(language::soft_wraps(config.language), window, cx);
                }
                let last = state.text().lines_len().saturating_sub(1) as u32;
                // The cursor first: putting it there asks the editor to
                // reveal it, and the scroll set after this replaces that.
                move_cursor(state, Position::new(pos.line.min(last), pos.character), cx);
                state.set_scroll_offset(scroll, cx);
            });
            self.block.text_replaced(cx);
            self.search.clear(cx);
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
    pub(super) fn toggle<V: 'static>(&mut self, window: &mut Window, cx: &mut Context<V>) {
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
            let at =
                if deleted { DiffPlace::FirstChange } else { DiffPlace::Line { line: pos.line as usize, column: pos.character, from_top } };
            self.refresh_diff(at, window, cx);
        }
        // The hidden side can't keep the keys.
        if had_focus {
            self.focus(window, cx);
        }
    }

    pub(super) fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.editor.focus_handle(cx).is_focused(window)
            || self.diff.as_ref().is_some_and(|d| d.read(cx).editors.iter().any(|e| e.focus_handle(cx).is_focused(window)))
    }

    /// What takes the keys: the editor, or the diff's working-tree side.
    pub(super) fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.read(cx).editors[1].focus_handle(cx),
            _ => self.editor.focus_handle(cx),
        }
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle(cx).focus(window, cx);
    }

    /// The cursor's line (0-based) and column, and how many rows below the
    /// top of the view its line is: in the diff pane, if shown, as ⌘D takes it.
    pub(super) fn cursor_line(&self, window: &Window, cx: &App) -> (usize, u32, f64) {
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
    pub(super) fn place<V: 'static>(&mut self, line: usize, column: u32, from_top: f64, window: &mut Window, cx: &mut Context<V>) {
        if self.showing_diff() {
            self.refresh_diff(DiffPlace::Line { line, column, from_top }, window, cx);
        } else {
            place_at(self.editor.clone(), line, column, from_top, window, cx, 0);
        }
    }

    pub(super) fn status(&self, cx: &App) -> Option<SharedString> {
        let file = self.file.as_ref()?;
        let status: SharedString = match &self.diff {
            Some(diff) if self.showing_diff() => diff.read(cx).status.clone(),
            _ => file.status().into(),
        };
        Some(if self.deleted { format!("{status} · deleted on disk").into() } else { status })
    }

    /// F7 / Shift+F7 within the shown file. False past its last (or before
    /// its first) change.
    pub(super) fn change<V: 'static>(&mut self, down: bool, window: &mut Window, cx: &mut Context<V>) -> bool {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.update(cx, |d, cx| d.jump_to_change(down, window, cx)),
            _ => jump_to_change(&self.editor, &self.marks, down, window, cx),
        }
    }

    /// Put the cursor on the first or last change of the file just loaded.
    pub(super) fn place_on_change(&mut self, first: bool, window: &mut Window, cx: &mut App) {
        if self.showing_diff() {
            return; // `load` placed the diff pane.
        }
        let lines = change_lines(&self.editor, &self.marks, cx);
        let row = if first { lines.first() } else { lines.last() };
        if let Some(&row) = row {
            place_line(&self.editor, row as u32, window, cx);
        }
    }

    pub(super) fn vi(&mut self, cmd: ViScroll, window: &mut Window, cx: &mut App) {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.update(cx, |d, cx| d.vi(cmd, window, cx)),
            _ => vi_scroll(&self.editor, cmd, window, cx),
        }
    }

    pub(super) fn word(&mut self, back: bool, big: bool, window: &mut Window, cx: &mut App) {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.update(cx, |d, cx| d.word(back, big, window, cx)),
            _ => word_motion(&self.editor, back, big, window, cx),
        }
    }

    pub(super) fn vertical(&mut self, down: bool, window: &mut Window, cx: &mut App) {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.update(cx, |d, cx| d.vertical(down, window, cx)),
            _ => self.block.vertical(down, cx),
        }
    }

    pub(super) fn line_edge(&mut self, end: bool, window: &mut Window, cx: &mut App) {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.update(cx, |d, cx| d.line_edge(end, window, cx)),
            _ => self.block.line_edge(end, cx),
        }
    }

    /// Run `f` on the editor that has the keys and its search matches: the
    /// editor, or the focused side of the diff pane.
    fn with_search<R>(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&Entity<EditorState>, &mut SearchMatches, &mut Window, &mut App) -> R,
    ) -> Option<R> {
        match &self.diff {
            Some(diff) if self.showing_diff() => diff.update(cx, |d, cx| d.with_search(window, cx, f)),
            _ => Some(f(&self.editor.clone(), &mut self.search, window, cx)),
        }
    }

    /// vi `*` (`forward`) or `#`: search for the keyword under the cursor.
    pub(super) fn search_keyword(&mut self, forward: bool, window: &mut Window, cx: &mut App) {
        let found = self.with_search(window, cx, |editor, matches, window, cx| {
            let (pattern, at) = keyword_pattern(editor, cx)?;
            search_step(editor, matches, &pattern, at, forward, window, cx);
            Some((pattern, editor.read(cx).search_session().query.clone()))
        });
        if let Some(Some((pattern, find))) = found {
            self.vi_search = Some((pattern, forward));
            self.find_seen = find;
        }
    }

    /// vi `n`, or `N` (`reverse`): go to the next match of the last search,
    /// in its direction or, with `reverse`, the other way.
    pub(super) fn search_again(&mut self, reverse: bool, window: &mut Window, cx: &mut App) {
        let last = self.vi_search.clone();
        let seen = self.find_seen.clone();
        let found = self.with_search(window, cx, |editor, matches, window, cx| {
            let session = editor.read(cx).search_session();
            let (pattern, forward, find) = if !session.query.is_empty() && session.query != seen {
                let pattern = vi::Pattern { text: session.query.clone(), whole_word: false, ignore_case: session.case_insensitive };
                (pattern, true, Some(session.query.clone()))
            } else {
                let (pattern, forward) = last?;
                (pattern, forward, None)
            };
            let at = editor.read(cx).cursor();
            search_step(editor, matches, &pattern, at, forward != reverse, window, cx);
            Some((pattern, forward, find))
        });
        if let Some(Some((pattern, forward, find))) = found {
            self.vi_search = Some((pattern, forward));
            if let Some(find) = find {
                self.find_seen = find;
            }
        }
    }

    /// `/` (`slash`) or ⌘F: open the editor's find.
    pub(super) fn open_find(&mut self, slash: bool, window: &mut Window, cx: &mut App) {
        if self.with_search(window, cx, |editor, _, _, cx| editor.update(cx, |state, cx| state.open_search(false, cx))).is_some() {
            self.slash_find = slash;
        }
    }

    /// Enter in find's field. After ⌘F it goes to the next match, as the
    /// field always did. After `/` it closes find, gives the editor back the
    /// keys and puts the cursor on the next match after it, as vi's
    /// `/text<Enter>` does, so n and N go on from there. An empty field
    /// repeats the last search forward.
    pub(super) fn find_enter(&mut self, window: &mut Window, cx: &mut App) {
        let slash = std::mem::take(&mut self.slash_find);
        let last = self.vi_search.clone();
        let found = self.with_search(window, cx, |editor, matches, window, cx| {
            if !slash {
                editor.update(cx, |state, cx| _ = state.next_search_match(cx));
                return None;
            }
            let session = editor.read(cx).search_session();
            let query = session.query.clone();
            let pattern = if query.is_empty() {
                last?.0
            } else {
                vi::Pattern { text: query.clone(), whole_word: false, ignore_case: session.case_insensitive }
            };
            editor.update(cx, |state, cx| {
                state.close_search(cx);
                state.focus(window, cx);
            });
            let at = editor.read(cx).cursor();
            search_step(editor, matches, &pattern, at, true, window, cx);
            Some((pattern, query))
        });
        if let Some(Some((pattern, query))) = found {
            self.vi_search = Some((pattern, true));
            self.find_seen = query;
        }
    }

    /// n / N step through the diff pane's changes, as F7 does: it is shown
    /// and has no search showing.
    pub(super) fn n_steps_changes(&self, window: &Window, cx: &App) -> bool {
        match &self.diff {
            Some(diff) if self.showing_diff() => !diff.read(cx).searching(window, cx),
            _ => false,
        }
    }

    /// Escape in the editor: hide the matches. n and N show them again.
    pub(super) fn clear_search(&mut self, cx: &mut App) {
        self.search.clear(cx);
        if let Some(diff) = &self.diff {
            diff.update(cx, |d, cx| d.clear_search(cx));
        }
    }

    pub(super) fn element(&self, cx: &App) -> AnyElement {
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
pub(super) fn move_cursor(state: &mut EditorState, pos: Position, cx: &mut Context<EditorState>) {
    let at = state.text().position_to_offset(&pos);
    state.set_selected_range(at..at, cx);
}
