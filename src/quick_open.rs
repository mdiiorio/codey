//! Quick open (⌘O): a field over the files of the All list, matched by
//! name (see `fuzzy`), with the best matches listed below it. The same panel
//! lists the shown file's symbols for Go to Symbol (⌘R), the repository's
//! for Go to Symbol in Repository (⇧⌘R), and the definitions to choose
//! from when go to definition finds more than one, and, without the field,
//! the scripts ⌘G can run.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::{
    ActiveTheme, Icon, IconName, IndexPath, h_flex,
    input::{Input, InputEvent, InputState},
    list::{List, ListDelegate, ListEvent, ListItem, ListState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::fuzzy;
use crate::index::{Hit, Index};
use crate::symbols::Symbol;

actions!(quick_open, [SelectNext, SelectPrevious, SelectPageDown, SelectPageUp, Open, Dismiss]);

/// The panel's key context. Its keys are bound on the field inside it, which
/// would otherwise take them (a one-line field swallows ↑ and ↓).
const CONTEXT: &str = "QuickOpen";
/// The panel without a field (the scripts to run): its keys are bound on the
/// panel itself, and letters are free for j / k.
const PICKER_CONTEXT: &str = "QuickPick";

/// Most rows listed; a query this loose is refined by typing more.
const MAX_ROWS: usize = 500;
const ROW_HEIGHT: Pixels = px(26.);
const FONT_SIZE: Pixels = px(13.);
/// The column of symbol kinds (`fn`, `struct`).
const TAG_WIDTH: Pixels = px(76.);
pub const PANEL_WIDTH: Pixels = px(640.);
const PANEL_HEIGHT: Pixels = px(400.);

pub fn bind_keys(cx: &mut App) {
    let field = format!("{CONTEXT} > Input");
    cx.bind_keys([
        KeyBinding::new("down", SelectNext, Some(&field)),
        KeyBinding::new("up", SelectPrevious, Some(&field)),
        KeyBinding::new("pagedown", SelectPageDown, Some(&field)),
        KeyBinding::new("pageup", SelectPageUp, Some(&field)),
        KeyBinding::new("enter", Open, Some(&field)),
        KeyBinding::new("escape", Dismiss, Some(&field)),
        KeyBinding::new("down", SelectNext, Some(PICKER_CONTEXT)),
        KeyBinding::new("up", SelectPrevious, Some(PICKER_CONTEXT)),
        KeyBinding::new("j", SelectNext, Some(PICKER_CONTEXT)),
        KeyBinding::new("k", SelectPrevious, Some(PICKER_CONTEXT)),
        KeyBinding::new("enter", Open, Some(PICKER_CONTEXT)),
        KeyBinding::new("escape", Dismiss, Some(PICKER_CONTEXT)),
    ]);
    // vi's j / k, with the modifier so the letters still type.
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-j", SelectNext, Some(&field)),
        KeyBinding::new("cmd-k", SelectPrevious, Some(&field)),
        KeyBinding::new("cmd-j", SelectNext, Some(PICKER_CONTEXT)),
        KeyBinding::new("cmd-k", SelectPrevious, Some(PICKER_CONTEXT)),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-j", SelectNext, Some(&field)),
        KeyBinding::new("ctrl-k", SelectPrevious, Some(&field)),
        KeyBinding::new("ctrl-j", SelectNext, Some(PICKER_CONTEXT)),
        KeyBinding::new("ctrl-k", SelectPrevious, Some(PICKER_CONTEXT)),
    ]);
}

pub enum Event {
    /// Open this file (relative to the directory).
    Open(SharedString),
    /// Go to this line (0-based) of the shown file.
    GoTo(u32),
    /// Open this file at this line (0-based).
    OpenAt(SharedString, u32),
    /// Run this script.
    Run(SharedString),
    Dismiss,
}

/// The shown file's symbols, for Go to Symbol.
#[derive(Clone)]
pub enum Symbols {
    /// Still being read in the background.
    Loading,
    Ready(Rc<Vec<Symbol>>),
    /// Why there are none to list (no symbols for the language, too large).
    Unavailable(SharedString),
}

pub struct QuickOpen {
    input: Entity<InputState>,
    /// The panel's own focus, for the panel without a field.
    focus: FocusHandle,
    list: Entity<ListState<Rows>>,
    /// A repository search running in the background; replacing it cancels it.
    search_task: Task<()>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<Event> for QuickOpen {}

/// The keys go to the field.
impl Focusable for QuickOpen {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.has_field(cx) { self.input.focus_handle(cx) } else { self.focus.clone() }
    }
}

impl QuickOpen {
    /// `files` are matched; `recent` (most recent first) are listed while
    /// the field is empty.
    pub fn new(files: Rc<Vec<String>>, recent: Vec<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_source(Source::Files { files, recent }, "File name", window, cx)
    }

    /// Go to Symbol over `symbols`. The empty field lists them all in file
    /// order, with the one the cursor (on line `cursor_line`) is in selected.
    pub fn symbols(symbols: Symbols, cursor_line: u32, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_source(Source::Symbols { symbols, cursor_line }, "Symbol name", window, cx)
    }

    /// The scripts ⌘G can run, the first selected; no field.
    pub fn scripts(scripts: Vec<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_source(Source::Scripts(scripts), "", window, cx)
    }

    /// Whether the panel has a field to type in: all but the scripts.
    fn has_field(&self, cx: &App) -> bool {
        !matches!(self.list.read(cx).delegate().source, Source::Scripts(_))
    }

    /// Go to Symbol in Repository over `index`, `None` while it is first read.
    pub fn repository(index: Option<Arc<Index>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source = Source::Repository { index, candidates: None, name: SharedString::default() };
        Self::with_source(source, "Symbol name", window, cx)
    }

    /// The definitions of `name` to choose from: `candidates` (indexes into
    /// `index`), or `None` while the index is first read.
    pub fn definitions(
        name: SharedString,
        index: Option<Arc<Index>>,
        candidates: Option<Vec<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let source = Source::Repository { index, candidates: Some(candidates.unwrap_or_default()), name };
        Self::with_source(source, "Filter definitions", window, cx)
    }

    /// The repository's symbols have been read (again), with the definitions
    /// to choose from if the panel lists those.
    pub fn set_index(&mut self, new: Arc<Index>, new_candidates: Option<Vec<usize>>, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |list, _| {
            if let Source::Repository { index, candidates, .. } = &mut list.delegate_mut().source {
                *index = Some(new);
                if candidates.is_some() {
                    *candidates = Some(new_candidates.unwrap_or_default());
                }
            }
        });
        self.search(window, cx);
    }

    /// The symbols have been read.
    pub fn set_symbols(&mut self, symbols: Symbols, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |list, _| {
            if let Source::Symbols { symbols: shown, .. } = &mut list.delegate_mut().source {
                *shown = symbols;
            }
        });
        self.search(window, cx);
    }

    fn with_source(source: Source, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let rows = Rows { source, rows: Vec::new(), selected: None, searching: false, pending: false, first: 0 };
        let list = cx.new(|cx| ListState::new(rows, window, cx));
        let subscriptions = [
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::Change = event {
                    this.search(window, cx);
                }
            }),
            // A click on a row.
            cx.subscribe(&list, |this, _, event: &ListEvent, cx| {
                if let ListEvent::Confirm(ix) = event {
                    this.open_row(ix.row, cx);
                }
            }),
        ];
        let focus = cx.focus_handle();
        let mut this = Self { input, focus, list, search_task: Task::ready(()), _subscriptions: subscriptions };
        this.search(window, cx);
        this
    }

    /// List the matches for the field's text, the best one selected. A
    /// search of the whole repository runs in the background; the rows
    /// already listed stay until it is done.
    fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().to_string();
        let Some(index) = self.list.update(cx, |list, _| list.delegate_mut().search(&query)) else {
            self.search_task = Task::ready(());
            return self.show_rows(window, cx);
        };
        self.search_task = cx.spawn_in(window, async move |this, cx| {
            let rows = cx
                .background_spawn(async move {
                    let found = index.search(&query);
                    found.into_iter().take(MAX_ROWS).map(|m| located_row(index.hit(m.index), m.name_ranges)).collect()
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.list.update(cx, |list, _| {
                    let rows_state = list.delegate_mut();
                    rows_state.rows = rows;
                    rows_state.pending = false;
                });
                this.show_rows(window, cx);
            });
        });
        cx.notify();
    }

    /// Select the row a search picked, scrolled into view.
    fn show_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| {
            let rows = &list.delegate().rows;
            let first = (!rows.is_empty()).then(|| IndexPath::new(list.delegate().first.min(rows.len() - 1)));
            list.set_selected_index(first, window, cx);
            match first {
                Some(ix) if ix.row > 0 => list.scroll_to_item(ix, ScrollStrategy::Center, window, cx),
                _ => list.scroll_to_item(IndexPath::default(), ScrollStrategy::Top, window, cx),
            }
            cx.notify();
        });
    }

    /// ↓ / ↑: select the next or previous row (or, with `page`, the row a
    /// page of visible rows away), stopping at the ends.
    fn select(&mut self, down: bool, page: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| {
            let Some(last) = list.delegate().rows.len().checked_sub(1) else { return };
            let step = if page {
                // The rows that fit in the list as last drawn.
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
    }

    fn open_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let event = match self.list.read(cx).delegate().rows.get(row) {
            Some(Row::File { path, .. }) => Event::Open(path.clone()),
            Some(Row::Symbol { line, .. }) => Event::GoTo(*line),
            Some(Row::Located { path, line, .. }) => Event::OpenAt(path.clone(), *line),
            Some(Row::Script(name)) => Event::Run(name.clone()),
            None => return,
        };
        cx.emit(event);
    }

    fn open(&mut self, _: &Open, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.list.read(cx).selected_index() {
            self.open_row(ix.row, cx);
        }
    }
}

impl Render for QuickOpen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_field = self.has_field(cx);
        let theme = cx.theme();
        let field = has_field.then(|| {
            let input = Input::new(&self.input).prefix(Icon::new(IconName::Search).text_color(theme.muted_foreground)).appearance(false);
            div().flex_none().px_2().py_1().border_b_1().border_color(theme.border).child(input)
        });
        // Without a field the panel is as tall as its rows.
        let height = if has_field { PANEL_HEIGHT } else { ROW_HEIGHT * self.list.read(cx).delegate().rows.len() as f32 + px(10.) };
        v_flex()
            .key_context(if has_field { CONTEXT } else { PICKER_CONTEXT })
            .when(!has_field, |this| this.track_focus(&self.focus))
            .on_action(cx.listener(|this, _: &SelectNext, w, cx| this.select(true, false, w, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, w, cx| this.select(false, false, w, cx)))
            .on_action(cx.listener(|this, _: &SelectPageDown, w, cx| this.select(true, true, w, cx)))
            .on_action(cx.listener(|this, _: &SelectPageUp, w, cx| this.select(false, true, w, cx)))
            .on_action(cx.listener(Self::open))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(Event::Dismiss)))
            .w_full()
            .h(height)
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .shadow_lg()
            .overflow_hidden()
            .children(field)
            .child(div().flex_1().min_h_0().py_1().child(List::new(&self.list)))
    }
}

/// What the panel lists.
enum Source {
    Files {
        files: Rc<Vec<String>>,
        recent: Vec<SharedString>,
    },
    Symbols {
        symbols: Symbols,
        cursor_line: u32,
    },
    /// The repository's symbols, `None` while first read. With `candidates`,
    /// only those: the definitions of `name`.
    Repository {
        index: Option<Arc<Index>>,
        candidates: Option<Vec<usize>>,
        name: SharedString,
    },
    /// Scripts to run, listed as they are, with no field.
    Scripts(Vec<SharedString>),
}

/// The list's rows: the matches, or (with an empty field) the recent files
/// or all the symbols.
struct Rows {
    source: Source,
    rows: Vec<Row>,
    selected: Option<usize>,
    /// The field has text in it.
    searching: bool,
    /// A search is running in the background.
    pending: bool,
    /// The row selected after a search.
    first: usize,
}

enum Row {
    File {
        path: SharedString,
        /// Byte ranges of the matched characters in the file name.
        name_ranges: Vec<Range<usize>>,
    },
    Symbol {
        tag: &'static str,
        name: SharedString,
        scope: SharedString,
        /// 0-based.
        line: u32,
        /// Byte ranges of the matched characters in the name.
        name_ranges: Vec<Range<usize>>,
    },
    /// A symbol in some file.
    Located {
        tag: &'static str,
        name: SharedString,
        scope: SharedString,
        path: SharedString,
        /// 0-based.
        line: u32,
        name_ranges: Vec<Range<usize>>,
    },
    /// A script to run.
    Script(SharedString),
}

fn located_row(hit: Hit, name_ranges: Vec<Range<usize>>) -> Row {
    Row::Located {
        tag: hit.symbol.kind.tag(),
        name: hit.symbol.name.clone().into(),
        scope: hit.symbol.scope.clone().into(),
        path: hit.path.to_string().into(),
        line: hit.symbol.line,
        name_ranges,
    }
}

fn symbol_row(symbol: &Symbol, name_ranges: Vec<Range<usize>>) -> Row {
    Row::Symbol {
        tag: symbol.kind.tag(),
        name: symbol.name.clone().into(),
        scope: symbol.scope.clone().into(),
        line: symbol.line,
        name_ranges,
    }
}

impl Rows {
    /// List the matches for `query`. Returns the index to search in the
    /// background instead, for a search of the whole repository.
    fn search(&mut self, query: &str) -> Option<Arc<Index>> {
        self.searching = !query.trim().is_empty();
        self.first = 0;
        self.pending = false;
        self.rows = match &self.source {
            Source::Repository { index: Some(index), candidates: None, .. } if self.searching => {
                self.pending = true;
                return Some(index.clone());
            }
            Source::Repository { index: Some(index), candidates: Some(candidates), .. } if self.searching => {
                // The names are all the same: match the paths, so typing part
                // of one picks it.
                let paths: Vec<String> = candidates.iter().map(|&i| index.hit(i).path.to_string()).collect();
                fuzzy::search(&paths, query).into_iter().map(|m| located_row(index.hit(candidates[m.index]), Vec::new())).collect()
            }
            Source::Repository { index: Some(index), candidates: Some(candidates), .. } => {
                candidates.iter().map(|&i| located_row(index.hit(i), Vec::new())).collect()
            }
            Source::Repository { .. } => Vec::new(),
            Source::Files { files, .. } if self.searching => fuzzy::search(files, query)
                .into_iter()
                .take(MAX_ROWS)
                .map(|m| Row::File { path: files[m.index].clone().into(), name_ranges: m.name_ranges })
                .collect(),
            Source::Files { recent, .. } => recent.iter().map(|path| Row::File { path: path.clone(), name_ranges: Vec::new() }).collect(),
            Source::Symbols { symbols: Symbols::Ready(symbols), .. } if self.searching => {
                let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
                fuzzy::search_names(&names, query)
                    .into_iter()
                    .take(MAX_ROWS)
                    .map(|m| symbol_row(&symbols[m.index], m.name_ranges))
                    .collect()
            }
            Source::Symbols { symbols: Symbols::Ready(symbols), cursor_line } => {
                // The last symbol starting at or above the cursor.
                self.first = symbols.iter().rposition(|s| s.line <= *cursor_line).unwrap_or(0);
                symbols.iter().map(|s| symbol_row(s, Vec::new())).collect()
            }
            Source::Symbols { .. } => Vec::new(),
            Source::Scripts(scripts) => scripts.iter().cloned().map(Row::Script).collect(),
        };
        None
    }
}

impl ListDelegate for Rows {
    type Item = ListItem;

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.rows.len()
    }

    fn render_item(&mut self, ix: IndexPath, _: &mut Window, cx: &mut Context<ListState<Self>>) -> Option<ListItem> {
        let row = self.rows.get(ix.row)?;
        let theme = cx.theme();
        let matched =
            HighlightStyle { color: Some(theme.list_highlight_foreground), font_weight: Some(FontWeight::BOLD), ..Default::default() };
        let muted = theme.muted_foreground;
        let content = match row {
            Row::File { path, name_ranges } => {
                let (dir, name) = fuzzy::split(path);
                let name =
                    StyledText::new(SharedString::from(name.to_string())).with_highlights(name_ranges.iter().map(|r| (r.clone(), matched)));
                let dir = (!dir.is_empty()).then(|| div().min_w_0().truncate().text_color(theme.muted_foreground).child(dir.to_string()));
                h_flex().gap_2().text_size(FONT_SIZE).child(div().flex_none().child(name)).children(dir)
            }
            Row::Symbol { tag, name, scope, line, name_ranges } => {
                let name = StyledText::new(name.clone()).with_highlights(name_ranges.iter().map(|r| (r.clone(), matched)));
                let scope = (!scope.is_empty()).then(|| div().min_w_0().truncate().text_color(muted).child(scope.clone()));
                h_flex()
                    .w_full()
                    .gap_2()
                    .text_size(FONT_SIZE)
                    .child(div().flex_none().w(TAG_WIDTH).whitespace_nowrap().text_xs().text_color(muted).child(*tag))
                    .child(div().flex_none().max_w(relative(0.6)).truncate().child(name))
                    .children(scope)
                    .child(div().flex_1())
                    .child(div().flex_none().text_xs().text_color(muted).child((line + 1).to_string()))
            }
            Row::Located { tag, name, scope, path, line, name_ranges } => {
                let name = StyledText::new(name.clone()).with_highlights(name_ranges.iter().map(|r| (r.clone(), matched)));
                let scope = (!scope.is_empty()).then(|| div().min_w_0().truncate().text_color(muted).child(scope.clone()));
                let (_, file) = fuzzy::split(path);
                h_flex()
                    .w_full()
                    .gap_2()
                    .text_size(FONT_SIZE)
                    .child(div().flex_none().w(TAG_WIDTH).whitespace_nowrap().text_xs().text_color(muted).child(*tag))
                    .child(div().flex_none().max_w(relative(0.5)).truncate().child(name))
                    .children(scope)
                    .child(div().flex_1())
                    .child(div().flex_none().text_xs().text_color(muted).child(format!("{file}:{}", line + 1)))
            }
            Row::Script(name) => h_flex().text_size(FONT_SIZE).child(name.clone()),
        };
        Some(ListItem::new(ix.row).h(ROW_HEIGHT).py_0().px_3().selected(self.selected == Some(ix.row)).child(content))
    }

    fn set_selected_index(&mut self, ix: Option<IndexPath>, _: &mut Window, _: &mut Context<ListState<Self>>) {
        self.selected = ix.map(|ix| ix.row);
    }

    fn render_empty(&mut self, _: &mut Window, cx: &mut Context<ListState<Self>>) -> impl IntoElement {
        let note: SharedString = match (&self.source, self.searching) {
            (Source::Scripts(_), _) => "No scripts".into(),
            (Source::Files { .. }, true) => "No matching files".into(),
            (Source::Files { .. }, false) => "Type part of a file name".into(),
            (Source::Symbols { symbols: Symbols::Loading, .. }, _) => "Reading symbols…".into(),
            (Source::Symbols { symbols: Symbols::Unavailable(why), .. }, _) => why.clone(),
            (Source::Symbols { .. }, true) => "No matching symbols".into(),
            (Source::Symbols { .. }, false) => "No symbols in this file".into(),
            (Source::Repository { index: None, .. }, _) => "Reading symbols…".into(),
            (Source::Repository { .. }, true) if self.pending => "Searching…".into(),
            (Source::Repository { candidates: Some(_), name, .. }, false) => format!("No definition of {name} found").into(),
            (Source::Repository { .. }, true) => "No matching symbols".into(),
            (Source::Repository { index: Some(index), .. }, false) => {
                format!("Type part of a symbol name: {} symbols in {} files", index.len(), index.file_count()).into()
            }
        };
        div().p_3().text_size(FONT_SIZE).text_color(cx.theme().muted_foreground).child(note)
    }
}
