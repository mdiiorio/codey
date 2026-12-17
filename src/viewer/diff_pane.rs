//! `DiffPane`: old and new side by side, padded level and scrolled together.

use super::*;

/// What the diff pane shows for one file.
pub(super) struct DiffPage {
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

/// The diff of the shown file against its `HEAD` version `base`.
pub(super) fn diff_page(file: &ViewerConfig, base: &str, text: String) -> DiffPage {
    // The diff made when the file was loaded, with the text the editor got
    // from the same load. A deleted file has none: its working tree is empty.
    let alignment = match &file.line_diff {
        Some(line_diff) if line_diff.fits(base, &text) => diff::align_with(base, &text, line_diff),
        _ => diff::align(base, &text),
    };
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
pub(super) struct DiffPane {
    /// Old (`HEAD`) on the left, new (working tree) on the right.
    pub(super) editors: [Entity<EditorState>; 2],
    /// Changed-line bands of each side; their providers change with the file.
    decorations: [LineDecorationCollection; 2],
    /// The changed words within those lines, darker.
    inline: [RangeDecorationCollection; 2],
    blocks: [BlockCursor; 2],
    /// Each side's matches of n and N's pattern.
    search: [SearchMatches; 2],
    labels: [SharedString; 2],
    pub(super) status: SharedString,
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
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let old = new_editor(String::new(), None, window, cx);
        let new = new_editor(String::new(), None, window, cx);
        let decorations = [&old, &new].map(|editor| {
            let empty = Rc::new(SideDecorations { side: diff::Side::default(), kind: Kind::Added, editor: WeakEntity::new_invalid() });
            editor.update(cx, |state, cx| state.create_line_decorations_collection(empty, cx))
        });

        let inline = [&old, &new].map(|editor| editor.update(cx, |state, cx| state.create_range_decorations_collection(Vec::new(), cx)));
        let blocks = [BlockCursor::new(&old, cx), BlockCursor::new(&new, cx)];
        let search = [SearchMatches::new(&old, cx), SearchMatches::new(&new, cx)];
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
            search,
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
    pub(super) fn show(&mut self, page: DiffPage, at: DiffPlace, window: &mut Window, cx: &mut Context<Self>) {
        let DiffPage { status, old_label, new_label, language, old_text, new_text, mut alignment } = page;
        self.labels = [old_label.into(), new_label.into()];
        self.status = status.into();
        let sides =
            [(old_text, std::mem::take(&mut alignment.old), Kind::Removed), (new_text, std::mem::take(&mut alignment.new), Kind::Added)];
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
                state.set_value(text, window, cx);
                state.set_soft_wrap(wrap, window, cx);
                state.set_spacer_provider(Some(padding), cx);
            });
            self.blocks[i].text_replaced(cx);
            self.search[i].clear(cx);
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
    pub(super) fn place(&mut self, at: DiffPlace, window: &mut Window, cx: &mut Context<Self>, attempt: u32) {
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
    pub(super) fn cursor_line(&self, window: &Window, cx: &App) -> (usize, u32, f64) {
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
    pub(super) fn jump_to_change(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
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
        let target =
            if forward { offsets.clone().find(|&(_, y)| y < current - 0.5) } else { offsets.rev().find(|&(_, y)| y > current + 0.5) };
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
    pub(super) fn vi(&mut self, cmd: ViScroll, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.focused(window, cx) {
            vi_scroll(&self.editors[i].clone(), cmd, window, cx);
        }
    }

    pub(super) fn word(&mut self, back: bool, big: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.focused(window, cx) {
            word_motion(&self.editors[i].clone(), back, big, window, cx);
        }
    }

    pub(super) fn vertical(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.focused(window, cx) {
            self.blocks[i].vertical(down, cx);
        }
    }

    /// Run `f` on the focused side's editor (or the side whose find field has
    /// the keys) and its search matches.
    pub(super) fn with_search<R>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&Entity<EditorState>, &mut SearchMatches, &mut Window, &mut App) -> R,
    ) -> Option<R> {
        // The keys may be in the side's find field.
        let i = self.editors.iter().position(|e| e.focus_handle(cx).contains_focused(window, cx))?;
        let editor = self.editors[i].clone();
        Some(f(&editor, &mut self.search[i], window, cx))
    }

    /// The focused side shows a search: its matches filled, or its find open.
    pub(super) fn searching(&self, window: &Window, cx: &App) -> bool {
        let Some(i) = self.editors.iter().position(|e| e.focus_handle(cx).contains_focused(window, cx)) else { return false };
        self.search[i].shown() || self.editors[i].read(cx).search_session().open
    }

    pub(super) fn clear_search(&mut self, cx: &mut App) {
        self.search.iter_mut().for_each(|s| s.clear(cx));
    }

    pub(super) fn line_edge(&mut self, end: bool, window: &mut Window, cx: &mut Context<Self>) {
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
