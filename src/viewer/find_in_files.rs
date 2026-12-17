//! Find in Files (⇧⌘F): a field over the listed files' text, the matching
//! lines below it, and the selected line's file below them. The search is
//! `crate::find`'s, in the background.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::{
    IndexPath,
    input::{Input, InputEvent, InputState},
    list::{List, ListDelegate, ListEvent, ListState},
};

use super::*;
use crate::{file, find};

actions!(find_in_files, [SelectNext, SelectPrevious, SelectPageDown, SelectPageUp, OpenMatch, Dismiss]);

const CONTEXT: &str = "FindInFiles";

const ROW_HEIGHT: Pixels = px(24.);
const FONT_SIZE: Pixels = px(13.);
pub(super) const PANEL_WIDTH: Pixels = px(1100.);
/// The list of matches; the file below takes the rest.
const LIST_HEIGHT: Pixels = px(240.);
/// Typing waits this long for the next key before searching.
const DEBOUNCE: Duration = Duration::from_millis(60);

pub(super) fn bind_keys(cx: &mut App) {
    let field = format!("{CONTEXT} > Input");
    cx.bind_keys([
        KeyBinding::new("down", SelectNext, Some(&field)),
        KeyBinding::new("up", SelectPrevious, Some(&field)),
        KeyBinding::new("pagedown", SelectPageDown, Some(&field)),
        KeyBinding::new("pageup", SelectPageUp, Some(&field)),
        KeyBinding::new("enter", OpenMatch, Some(&field)),
        KeyBinding::new("escape", Dismiss, Some(&field)),
    ]);
}

pub(super) enum FindEvent {
    /// Open this file at this line (0-based).
    OpenAt(SharedString, u32),
    Dismiss,
}

/// The last text searched for, shown in the field when the panel opens
/// again: in any window, until the process ends.
static LAST_QUERY: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// Sets its flag when dropped, so a replaced search stops.
struct Cancel(Arc<AtomicBool>);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(super) struct FindPanel {
    input: Entity<InputState>,
    list: Entity<ListState<Matches>>,
    preview: Entity<EditorState>,
    /// The matches on the previewed line.
    preview_marks: RangeDecorationCollection,
    /// The file in `preview`, and the query its marks are for.
    previewed: Option<SharedString>,
    root: Arc<PathBuf>,
    files: Arc<Vec<String>>,
    /// "4 matches in 2 files".
    summary: SharedString,
    search_task: Task<()>,
    search_cancel: Option<Cancel>,
    preview_task: Task<()>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<FindEvent> for FindPanel {}

/// The keys go to the field.
impl Focusable for FindPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl FindPanel {
    pub(super) fn new(root: PathBuf, files: &[String], window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The last search, selected so typing replaces it.
        let last = LAST_QUERY.lock().map(|q| q.clone()).unwrap_or_default();
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("Text to find").default_value(last.clone());
            state.select_all(window, cx);
            state
        });
        let matches = Matches { rows: Vec::new(), files: Arc::default(), selected: None, query: String::new(), searching: false };
        let list = cx.new(|cx| ListState::new(matches, window, cx));
        let preview = new_editor(String::new(), None, window, cx);
        let preview_marks = preview.update(cx, |state, cx| state.create_range_decorations_collection(Vec::new(), cx));
        let subscriptions = [
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::Change = event {
                    this.search(window, cx);
                }
            }),
            // A click on a row selects it; Enter opens it.
            cx.subscribe_in(&list, window, |this, _, event: &ListEvent, window, cx| {
                if let ListEvent::Confirm(_) | ListEvent::Select(_) = event {
                    this.show_selected(window, cx);
                }
            }),
        ];
        let mut this = Self {
            input,
            list,
            preview,
            preview_marks,
            previewed: None,
            root: Arc::new(root),
            files: Arc::new(files.to_vec()),
            summary: SharedString::default(),
            search_task: Task::ready(()),
            search_cancel: None,
            preview_task: Task::ready(()),
            _subscriptions: subscriptions,
        };
        if !last.is_empty() {
            this.search(window, cx);
        }
        this
    }

    /// Search for the field's text in the background, after a short pause
    /// for more typing. The rows listed stay until it is done.
    fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().to_string();
        let flag = Arc::new(AtomicBool::new(false));
        // Stops the last search, if it is still running.
        self.search_cancel = Some(Cancel(flag.clone()));
        if query.is_empty() {
            self.search_task = Task::ready(());
            self.summary = SharedString::default();
            self.list.update(cx, |list, _| {
                let matches = list.delegate_mut();
                matches.rows.clear();
                matches.query.clear();
                matches.searching = false;
            });
            return self.show_rows(window, cx);
        }
        if let Ok(mut last) = LAST_QUERY.lock() {
            last.clone_from(&query);
        }
        self.list.update(cx, |list, _| list.delegate_mut().searching = true);
        let (root, files) = (self.root.clone(), self.files.clone());
        self.search_task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            let found = {
                let (files, query) = (files.clone(), query.clone());
                cx.background_spawn(async move { find::search(&root, &files, &query, &flag) }).await
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let file_count = {
                    let mut seen: Vec<usize> = found.matches.iter().map(|m| m.file).collect();
                    seen.dedup();
                    seen.len()
                };
                let n = found.matches.len();
                let plus = if found.truncated { "+" } else { "" };
                let s = |n: usize| if n == 1 { "" } else { "s" };
                this.summary = if n == 0 {
                    SharedString::default()
                } else {
                    format!("{n}{plus} match{} in {file_count} file{}", if n == 1 { "" } else { "es" }, s(file_count)).into()
                };
                this.list.update(cx, |list, _| {
                    let matches = list.delegate_mut();
                    matches.rows = found.matches;
                    matches.files = files;
                    matches.query = query;
                    matches.searching = false;
                });
                this.show_rows(window, cx);
            });
        });
        cx.notify();
    }

    /// Select the first row after a search.
    fn show_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| {
            let first = (!list.delegate().rows.is_empty()).then(|| IndexPath::new(0));
            list.set_selected_index(first, window, cx);
            list.scroll_to_item(IndexPath::default(), ScrollStrategy::Top, window, cx);
            cx.notify();
        });
        self.show_selected(window, cx);
    }

    /// ↓ / ↑: the next or previous row (or a page of them), stopping at the ends.
    fn select(&mut self, down: bool, page: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| {
            let Some(last) = list.delegate().rows.len().checked_sub(1) else { return };
            let step = if page {
                let height = list.scroll_handle().bounds().size.height;
                ((height / ROW_HEIGHT).floor() as usize).max(1)
            } else {
                1
            };
            let row = match list.selected_index() {
                Some(ix) if down => (ix.row + step).min(last),
                Some(ix) => ix.row.saturating_sub(step),
                None => 0,
            };
            list.set_selected_index(Some(IndexPath::new(row)), window, cx);
            list.scroll_to_selected_item(window, cx);
            cx.notify();
        });
        self.show_selected(window, cx);
    }

    /// The selected match's file and line.
    fn selected(&self, cx: &App) -> Option<(SharedString, u32, String)> {
        let list = self.list.read(cx);
        let matches = list.delegate();
        let m = matches.rows.get(list.selected_index()?.row)?;
        Some((matches.files[m.file].clone().into(), m.line, matches.query.clone()))
    }

    /// Show the selected match's file below the list, at its line. The file
    /// is read in the background unless it is the one shown.
    fn show_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, line, query)) = self.selected(cx) else {
            self.preview_task = Task::ready(());
            self.previewed = None;
            self.preview.update(cx, |state, cx| state.set_value(String::new(), window, cx));
            self.preview_marks.clear(cx);
            cx.notify();
            return;
        };
        if self.previewed.as_ref() == Some(&path) {
            self.preview_task = Task::ready(());
            return self.place_preview(line, &query, window, cx);
        }
        let full = self.root.join(path.as_ref());
        self.preview_task = cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_spawn(async move {
                    let loaded = file::load_path(&full).ok()?;
                    let lang = language::detect(Some(&loaded.path), loaded.first_line(), None);
                    let too_large = language::too_large_to_highlight(loaded.text.len(), loaded.line_count());
                    Some((loaded.text, if too_large { None } else { lang }, !too_large))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let (text, lang, wrap) = loaded.unwrap_or_default();
                this.preview.update(cx, |state, cx| {
                    state.set_highlighter(lang.unwrap_or(""), cx);
                    state.set_value(text, window, cx);
                    // Every language wraps here, so the whole match line shows;
                    // a file over the highlighting cutoff doesn't, to stay fast.
                    // After the text, as in the file pane.
                    state.set_soft_wrap(wrap, window, cx);
                });
                this.previewed = Some(path);
                this.place_preview(line, &query, window, cx);
            });
        });
    }

    /// Put the preview's cursor on `line` and mark `query` on it.
    fn place_preview(&mut self, line: u32, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let ranges = {
            let text = self.preview.read(cx).text();
            let line = (line as usize).min(text.lines_len().saturating_sub(1));
            let start = text.line_start_offset(line);
            let shown = text.slice_line(line).to_string().to_ascii_lowercase();
            let needle = query.to_ascii_lowercase();
            let color = cx.theme().warning.opacity(0.35);
            shown
                .match_indices(&needle)
                .map(|(at, _)| {
                    RangeDecoration::new(start + at..start + at + needle.len()).with_style(RangeDecorationStyle::Fill).with_color(color)
                })
                .collect::<Vec<_>>()
        };
        self.preview_marks.set(ranges, cx);
        // Placing the cursor focuses the editor: the field keeps the keys.
        let field_focused = self.input.focus_handle(cx).is_focused(window);
        place_line(&self.preview, line, window, cx);
        if field_focused {
            self.input.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    fn open(&mut self, _: &OpenMatch, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((path, line, _)) = self.selected(cx) {
            cx.emit(FindEvent::OpenAt(path, line));
        }
    }
}

impl Render for FindPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let header = h_flex()
            .flex_none()
            .gap_3()
            .px_3()
            .pt_2()
            .text_size(FONT_SIZE)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Find in Files"))
            .child(div().text_color(theme.muted_foreground).child(self.summary.clone()));
        let input = Input::new(&self.input).prefix(Icon::new(IconName::Search).text_color(theme.muted_foreground));
        let path_bar = self.previewed.clone().map(|path| {
            let (dir, name) = crate::fuzzy::split(&path);
            h_flex()
                .flex_none()
                .gap_2()
                .px_3()
                .py_1()
                .border_t_1()
                .border_color(theme.border)
                .text_size(FONT_SIZE)
                .child(div().flex_none().child(name.to_string()))
                .child(div().min_w_0().truncate().text_color(theme.muted_foreground).child(dir.to_string()))
        });
        v_flex()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &SelectNext, w, cx| this.select(true, false, w, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, w, cx| this.select(false, false, w, cx)))
            .on_action(cx.listener(|this, _: &SelectPageDown, w, cx| this.select(true, true, w, cx)))
            .on_action(cx.listener(|this, _: &SelectPageUp, w, cx| this.select(false, true, w, cx)))
            .on_action(cx.listener(Self::open))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(FindEvent::Dismiss)))
            .size_full()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .shadow_lg()
            .overflow_hidden()
            .child(header)
            .child(div().flex_none().px_2().py_2().child(input))
            .child(div().flex_none().h(LIST_HEIGHT).border_t_1().border_color(theme.border).py_1().child(List::new(&self.list)))
            .children(path_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(theme.border)
                    .when(self.previewed.is_some(), |this| this.child(editor_element(&self.preview, true, cx))),
            )
    }
}

/// The list's rows: the lines found.
struct Matches {
    rows: Vec<find::LineMatch>,
    /// The files the rows' `file` indexes into.
    files: Arc<Vec<String>>,
    selected: Option<usize>,
    /// What `rows` were found for.
    query: String,
    /// A search is running.
    searching: bool,
}

impl ListDelegate for Matches {
    type Item = ListItem;

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.rows.len()
    }

    fn render_item(&mut self, ix: IndexPath, _: &mut Window, cx: &mut Context<ListState<Self>>) -> Option<ListItem> {
        let m = self.rows.get(ix.row)?;
        let theme = cx.theme();
        let matched = HighlightStyle { background_color: Some(theme.warning.opacity(0.35)), ..Default::default() };
        let text = StyledText::new(SharedString::from(m.text.clone())).with_highlights(m.ranges.iter().map(|r| (r.clone(), matched)));
        let (_, name) = crate::fuzzy::split(&self.files[m.file]);
        let content = h_flex()
            .w_full()
            .gap_3()
            .text_size(FONT_SIZE)
            .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(text))
            .child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(format!("{name} {}", m.line + 1)));
        Some(ListItem::new(ix.row).h(ROW_HEIGHT).py_0().px_3().selected(self.selected == Some(ix.row)).child(content))
    }

    fn set_selected_index(&mut self, ix: Option<IndexPath>, _: &mut Window, _: &mut Context<ListState<Self>>) {
        self.selected = ix.map(|ix| ix.row);
    }

    fn render_empty(&mut self, _: &mut Window, cx: &mut Context<ListState<Self>>) -> impl IntoElement {
        let note = if self.searching {
            "Searching…"
        } else if self.query.is_empty() {
            "Type text to find in the listed files"
        } else {
            "No matches"
        };
        div().p_3().text_size(FONT_SIZE).text_color(cx.theme().muted_foreground).child(note)
    }
}
