//! Quick open (⌘O): a field over the files of the All list, matched by
//! name (see `fuzzy`), with the best matches listed below it. The same panel
//! lists the shown file's symbols for Go to Symbol (⌘R).

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme, Icon, IconName, IndexPath, h_flex,
    input::{Input, InputEvent, InputState},
    list::{List, ListDelegate, ListEvent, ListItem, ListState},
    v_flex,
};
use gpui_kit::*;

use crate::fuzzy;
use crate::symbols::Symbol;

actions!(quick_open, [SelectNext, SelectPrevious, Open, Dismiss]);

/// The panel's key context. Its keys are bound on the field inside it, which
/// would otherwise take them (a one-line field swallows ↑ and ↓).
const CONTEXT: &str = "QuickOpen";

/// Most rows listed; a query this loose is refined by typing more.
const MAX_ROWS: usize = 500;
const ROW_HEIGHT: Pixels = px(26.);
const FONT_SIZE: Pixels = px(13.);
/// The column of symbol kinds (`fn`, `struct`).
const TAG_WIDTH: Pixels = px(64.);
pub const PANEL_WIDTH: Pixels = px(640.);
const PANEL_HEIGHT: Pixels = px(400.);

pub fn bind_keys(cx: &mut App) {
    let field = format!("{CONTEXT} > Input");
    cx.bind_keys([
        KeyBinding::new("down", SelectNext, Some(&field)),
        KeyBinding::new("up", SelectPrevious, Some(&field)),
        KeyBinding::new("enter", Open, Some(&field)),
        KeyBinding::new("escape", Dismiss, Some(&field)),
    ]);
}

pub enum Event {
    /// Open this file (relative to the directory).
    Open(SharedString),
    /// Go to this line (0-based) of the shown file.
    GoTo(u32),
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
    list: Entity<ListState<Rows>>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<Event> for QuickOpen {}

/// The keys go to the field.
impl Focusable for QuickOpen {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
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
        let rows = Rows { source, rows: Vec::new(), selected: None, searching: false, first: 0 };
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
        let mut this = Self { input, list, _subscriptions: subscriptions };
        this.search(window, cx);
        this
    }

    /// List the matches for the field's text, the best one selected.
    fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().to_string();
        self.list.update(cx, |list, cx| {
            list.delegate_mut().search(&query);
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

    /// ↓ / ↑: select the next or previous row, stopping at the ends.
    fn select(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| {
            let Some(last) = list.delegate().rows.len().checked_sub(1) else { return };
            let row = match list.selected_index() {
                Some(ix) if down => (ix.row + 1).min(last),
                Some(ix) => ix.row.saturating_sub(1),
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
        let theme = cx.theme();
        let field = Input::new(&self.input).prefix(Icon::new(IconName::Search).text_color(theme.muted_foreground)).appearance(false);
        v_flex()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &SelectNext, w, cx| this.select(true, w, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, w, cx| this.select(false, w, cx)))
            .on_action(cx.listener(Self::open))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(Event::Dismiss)))
            .w_full()
            .h(PANEL_HEIGHT)
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .shadow_lg()
            .overflow_hidden()
            .child(div().flex_none().px_2().py_1().border_b_1().border_color(theme.border).child(field))
            .child(div().flex_1().min_h_0().child(List::new(&self.list)))
    }
}

/// What the panel lists.
enum Source {
    Files { files: Rc<Vec<String>>, recent: Vec<SharedString> },
    Symbols { symbols: Symbols, cursor_line: u32 },
}

/// The list's rows: the matches, or (with an empty field) the recent files
/// or all the symbols.
struct Rows {
    source: Source,
    rows: Vec<Row>,
    selected: Option<usize>,
    /// The field has text in it.
    searching: bool,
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
    fn search(&mut self, query: &str) {
        self.searching = !query.trim().is_empty();
        self.first = 0;
        self.rows = match &self.source {
            Source::Files { files, .. } if self.searching => fuzzy::search(files, query)
                .into_iter()
                .take(MAX_ROWS)
                .map(|m| Row::File { path: files[m.index].clone().into(), name_ranges: m.name_ranges })
                .collect(),
            Source::Files { recent, .. } => {
                recent.iter().map(|path| Row::File { path: path.clone(), name_ranges: Vec::new() }).collect()
            }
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
        };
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
        let matched = HighlightStyle { color: Some(theme.list_highlight_foreground), font_weight: Some(FontWeight::BOLD), ..Default::default() };
        let content = match row {
            Row::File { path, name_ranges } => {
                let (dir, name) = fuzzy::split(path);
                let name = StyledText::new(SharedString::from(name.to_string())).with_highlights(name_ranges.iter().map(|r| (r.clone(), matched)));
                let dir = (!dir.is_empty()).then(|| div().min_w_0().truncate().text_color(theme.muted_foreground).child(dir.to_string()));
                h_flex().gap_2().text_size(FONT_SIZE).child(div().flex_none().child(name)).children(dir)
            }
            Row::Symbol { tag, name, scope, line, name_ranges } => {
                let name = StyledText::new(name.clone()).with_highlights(name_ranges.iter().map(|r| (r.clone(), matched)));
                let muted = theme.muted_foreground;
                let scope = (!scope.is_empty()).then(|| div().min_w_0().truncate().text_color(muted).child(scope.clone()));
                h_flex()
                    .w_full()
                    .gap_2()
                    .text_size(FONT_SIZE)
                    .child(div().flex_none().w(TAG_WIDTH).text_xs().text_color(muted).child(*tag))
                    .child(div().flex_none().max_w(relative(0.6)).truncate().child(name))
                    .children(scope)
                    .child(div().flex_1())
                    .child(div().flex_none().text_xs().text_color(muted).child((line + 1).to_string()))
            }
        };
        Some(ListItem::new(ix.row).h(ROW_HEIGHT).py_0().px_3().selected(self.selected == Some(ix.row)).child(content))
    }

    fn set_selected_index(&mut self, ix: Option<IndexPath>, _: &mut Window, _: &mut Context<ListState<Self>>) {
        self.selected = ix.map(|ix| ix.row);
    }

    fn render_empty(&mut self, _: &mut Window, cx: &mut Context<ListState<Self>>) -> impl IntoElement {
        let note: SharedString = match (&self.source, self.searching) {
            (Source::Files { .. }, true) => "No matching files".into(),
            (Source::Files { .. }, false) => "Type part of a file name".into(),
            (Source::Symbols { symbols: Symbols::Loading, .. }, _) => "Reading symbols…".into(),
            (Source::Symbols { symbols: Symbols::Unavailable(why), .. }, _) => why.clone(),
            (Source::Symbols { .. }, true) => "No matching symbols".into(),
            (Source::Symbols { .. }, false) => "No symbols in this file".into(),
        };
        div().p_3().text_size(FONT_SIZE).text_color(cx.theme().muted_foreground).child(note)
    }
}
