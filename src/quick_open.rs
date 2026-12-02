//! Quick open (⌘O): a field over the files of the All list, matched by
//! name (see `fuzzy`), with the best matches listed below it.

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

actions!(quick_open, [SelectNext, SelectPrevious, Open, Dismiss]);

/// The panel's key context. Its keys are bound on the field inside it, which
/// would otherwise take them (a one-line field swallows ↑ and ↓).
const CONTEXT: &str = "QuickOpen";

/// Most rows listed; a query this loose is refined by typing more.
const MAX_ROWS: usize = 500;
const ROW_HEIGHT: Pixels = px(26.);
const FONT_SIZE: Pixels = px(13.);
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
    Dismiss,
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
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("File name"));
        let rows = Rows { files, recent, rows: Vec::new(), selected: None, searching: false };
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
            let first = (!list.delegate().rows.is_empty()).then(IndexPath::default);
            list.set_selected_index(first, window, cx);
            list.scroll_to_item(IndexPath::default(), ScrollStrategy::Top, window, cx);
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
        if let Some(path) = self.list.read(cx).delegate().rows.get(row).map(|r| r.path.clone()) {
            cx.emit(Event::Open(path));
        }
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

/// The list's rows: the matches, or the recent files.
struct Rows {
    files: Rc<Vec<String>>,
    recent: Vec<SharedString>,
    rows: Vec<Row>,
    selected: Option<usize>,
    /// The field has text in it.
    searching: bool,
}

struct Row {
    path: SharedString,
    /// Byte ranges of the matched characters in the file name.
    name_ranges: Vec<Range<usize>>,
}

impl Rows {
    fn search(&mut self, query: &str) {
        self.searching = !query.trim().is_empty();
        self.rows = if self.searching {
            fuzzy::search(&self.files, query)
                .into_iter()
                .take(MAX_ROWS)
                .map(|m| Row { path: self.files[m.index].clone().into(), name_ranges: m.name_ranges })
                .collect()
        } else {
            self.recent.iter().map(|path| Row { path: path.clone(), name_ranges: Vec::new() }).collect()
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
        let (dir, name) = fuzzy::split(&row.path);
        let matched = HighlightStyle { color: Some(theme.list_highlight_foreground), font_weight: Some(FontWeight::BOLD), ..Default::default() };
        let name = StyledText::new(SharedString::from(name.to_string())).with_highlights(row.name_ranges.iter().map(|r| (r.clone(), matched)));
        let dir = (!dir.is_empty()).then(|| div().min_w_0().truncate().text_color(theme.muted_foreground).child(dir.to_string()));
        Some(
            ListItem::new(ix.row)
                .h(ROW_HEIGHT)
                .py_0()
                .px_3()
                .selected(self.selected == Some(ix.row))
                .child(h_flex().gap_2().text_size(FONT_SIZE).child(div().flex_none().child(name)).children(dir)),
        )
    }

    fn set_selected_index(&mut self, ix: Option<IndexPath>, _: &mut Window, _: &mut Context<ListState<Self>>) {
        self.selected = ix.map(|ix| ix.row);
    }

    fn render_empty(&mut self, _: &mut Window, cx: &mut Context<ListState<Self>>) -> impl IntoElement {
        let note = if self.searching { "No matching files" } else { "Type part of a file name" };
        div().p_3().text_size(FONT_SIZE).text_color(cx.theme().muted_foreground).child(note)
    }
}
