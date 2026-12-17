//! `DirView`: a window's root view, the file tree beside a `FilePane`, with
//! its two lists, opening files, the status bar and the watcher.

use super::*;
use crate::program_status;
use crate::run;
use gpui_kit::base::ElementExt as _;

mod jumps;

use jumps::Definitions;

/// `not a git repository` → `Not a git repository`.
fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Width the tree starts at.
pub(super) const TREE_WIDTH: Pixels = px(260.);
/// Tree row metrics, after JetBrains' project tree: compact rows, small text
/// and a wide indent per level.
const TREE_ROW_HEIGHT: Pixels = px(24.);
const TREE_FONT_SIZE: Pixels = px(13.);
const TREE_INDENT: Pixels = px(19.);
const TREE_PADDING_LEFT: Pixels = px(12.);

/// The space TabBar leaves between two small underlined tabs.
const EDITOR_TAB_GAP: Pixels = px(12.);

/// The tree's two lists, in tab order.
/// The whole directory window. A key bound here gives way to the same key
/// bound inside it (the pickers' ⌘J), which one bound to no context wouldn't.
pub(super) const KEY_CONTEXT: &str = "DirView";

const ALL_FILES: usize = 0;
const CHANGED_FILES: usize = 1;

/// A tree row for `node`; `expanded` says which directory paths start open.
fn tree_item(node: dir::Node, expanded: &dyn Fn(&str) -> bool) -> TreeItem {
    let open = expanded(&node.path);
    let children: Vec<TreeItem> = node.children.into_iter().map(|n| tree_item(n, expanded)).collect();
    TreeItem::new(node.path, node.name).children(children).expanded(open)
}

/// The row of the directory that holds row `ix`.
fn parent_row(tree: &TreeState, ix: usize) -> Option<usize> {
    let depth = tree.entry(ix)?.depth();
    (0..ix).rev().find(|&i| tree.entry(i).is_some_and(|e| e.depth() < depth))
}

fn row_count(tree: &TreeState) -> usize {
    (0..).find(|&i| tree.entry(i).is_none()).unwrap_or(0)
}

/// The file of the changed list after `open` (or before it, unless `down`)
/// that has changes to show, with what was read of it. The list is read again
/// first, as showing it does, so it's current. Files that can't be shown or
/// have no marks (binary, too large, or changed back since) are passed over.
fn next_changed_file(
    load_changed: &(dyn Fn() -> Result<dir::Changed, GitError> + Send + Sync),
    load: &(dyn Fn(&str) -> Result<ViewerConfig, LoadError> + Send + Sync),
    open: Option<&str>,
    down: bool,
) -> Option<(String, ViewerConfig)> {
    let files = dir::file_paths(&load_changed().ok()?.nodes);
    let here = open.and_then(|open| files.iter().position(|f| f == open));
    let order: Vec<&String> = match (here, down) {
        (Some(i), true) => files[i + 1..].iter().collect(),
        (Some(i), false) => files[..i].iter().rev().collect(),
        (None, true) => files.iter().collect(),
        (None, false) => files.iter().rev().collect(),
    };
    order.into_iter().find_map(|path| {
        let config = load(path).ok()?;
        config.marks.as_ref().is_some_and(|m| !m.is_empty()).then(|| (path.clone(), config))
    })
}

pub struct DirView {
    /// One tree per list, so each keeps its own selection and open directories.
    trees: [Entity<TreeState>; 2],
    /// Which list is shown: `ALL_FILES` or `CHANGED_FILES`.
    mode: usize,
    /// The change letter of each changed file, shown in both lists. Read in
    /// the background when the window opens, then kept up to date by the
    /// watcher and by showing the changed list.
    marks: Rc<std::collections::HashMap<String, char>>,
    /// Shown in place of the changed list when it's empty or git failed.
    changed_note: Option<SharedString>,
    pane: FilePane,
    /// Relative path of the opened file, whether it could be shown or not.
    open: Option<SharedString>,
    /// Shown in place of the editor: a hint before a file is picked, or why
    /// the selected one can't be shown.
    message: Option<SharedString>,
    /// Shown in place of the editor when the open file is an image. The
    /// editor then holds an empty file, so its keys (F7, ⌘D) find nothing.
    image: Option<ShownImage>,
    dir_status: SharedString,
    status: SharedString,
    load: LoadFile,
    reload: ReloadDir,
    load_changed: LoadChanged,
    /// The split between the tree and the file, to save the tree's width.
    pub(super) split: Entity<ResizableState>,
    /// The tree's width at launch.
    tree_width: Pixels,
    /// The Code and Terminal tab bar's width when last drawn, to cap each tab at
    /// half of it. TabBar won't shrink a tab below its label otherwise.
    editor_tabs_width: Rc<std::cell::Cell<Pixels>>,
    /// The All list's files, in its order, for quick open.
    files: Rc<Vec<String>>,
    /// Files opened in this window, most recent first.
    recent: Vec<SharedString>,
    /// Where the cursor was in each file of `recent` when another replaced
    /// it, for Ctrl+Tab to come back to.
    left_at: std::collections::HashMap<SharedString, Place>,
    /// Where ⌘[ goes back to: the places jumps left, the last one last.
    back: Vec<Place>,
    /// Where ⌘] goes forward to, after ⌘[: the last one last.
    forward: Vec<Place>,
    quick_open: Option<QuickOpenPanel>,
    /// Find in Files while it is shown.
    find: Option<FindShown>,
    /// Reading the shown file's symbols, for the file `generation` given.
    symbols_reading: Option<(u64, Task<()>)>,
    /// The symbol the cursor is in, for the status bar (`impl Viewer › open`).
    breadcrumb: SharedString,
    /// What the repository has checked out (`main`, `worktree wt2 · fix`),
    /// at the right end of the status bar; empty outside git.
    branch: SharedString,
    /// The file generation and cursor line `breadcrumb` is for.
    breadcrumb_at: Option<(u64, u32)>,
    /// Every listed file's symbols, for ⇧⌘R and go to definition. Read on
    /// first use, then again on use after the watcher saw a change.
    index: Option<Arc<Index>>,
    /// The watcher saw a change since `index` was read.
    index_stale: bool,
    /// Reading the index in the background.
    index_reading: Option<Task<()>>,
    /// ⌘B, waiting for the index to be read.
    definition_wanted: Option<Lookup>,
    /// The last definitions found for a ⌘-hovered name, followed on ⌘-click.
    hovered: Option<(Lookup, Vec<usize>)>,
    /// The listed directory, canonical.
    root: std::path::PathBuf,
    /// Sorts what the watcher reports against what the window shows.
    classifier: watch::Classifier,
    /// The terminal tab's view, made the first time the tab is shown, so no
    /// shell starts with the window.
    terminal: Option<Entity<TerminalView>>,
    /// The terminal tab is shown in place of the file.
    show_terminal: bool,
    /// Watches the directory while the window is open.
    _watch: Task<()>,
    /// Reading a file to show, in the background. A newer request replaces
    /// it, which drops (and so cancels) the older one: the last file asked
    /// for is the one shown.
    loading: Option<Task<()>>,
    /// Reading the changed list for ⌘0 (and R on it).
    changed_reading: Option<Task<()>>,
    /// Listing the directory again for R.
    relisting: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// How long the watcher waits after a change for more before acting, so a
/// save that writes in steps, or a checkout, is taken in once.
const WATCH_DEBOUNCE: Duration = Duration::from_millis(100);

/// What quick open's panel lists.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelKind {
    /// ⌘O.
    Files,
    /// ⌘R.
    Symbols,
    /// ⇧⌘R.
    Repository,
    /// Go to definition found more than one.
    Definitions,
    /// ⌘G: the scripts to run.
    Scripts,
}

/// A name to find the definitions of, and where it was asked for: the
/// definition there, if it is one, is passed over.
#[derive(Clone)]
struct Lookup {
    name: SharedString,
    path: SharedString,
    /// 0-based.
    line: u32,
}

/// Quick open (or Go to Symbol) while it is shown.
struct QuickOpenPanel {
    view: Entity<QuickOpen>,
    kind: PanelKind,
    /// Holds the panel, so focus leaving it can close it.
    focus: FocusHandle,
    /// Where the keyboard was before, to return it on Escape.
    return_focus: Option<FocusHandle>,
    _subscriptions: [Subscription; 2],
}

/// Find in Files while it is shown.
struct FindShown {
    view: Entity<FindPanel>,
    /// Holds the panel, so focus leaving it can close it.
    focus: FocusHandle,
    /// Where the keyboard was before, to return it on Escape.
    return_focus: Option<FocusHandle>,
    _subscriptions: [Subscription; 2],
}

/// Files kept for quick open's empty field.
const MAX_RECENT: usize = 50;

/// Places kept for ⌘[ (and for ⌘]).
pub(super) const MAX_HISTORY: usize = 100;

/// A place in a file to go back to: the cursor, and where its line was on screen.
#[derive(Clone, Debug)]
pub(super) struct Place {
    path: SharedString,
    /// 0-based.
    line: usize,
    column: u32,
    /// Rows from the top of the view to the cursor's line.
    from_top: f64,
}

impl Place {
    /// Close enough to `other` not to keep both.
    pub(super) fn same_as(&self, other: &Place) -> bool {
        self.path == other.path && self.line == other.line
    }
}

impl DirView {
    pub(super) fn new(config: DirConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let DirConfig { status, root, title: _, nodes, truncated, load, reload, changed, start } = config;
        let message = if nodes.is_empty() { "No files" } else { "Select a file" };

        let files = Rc::new(dir::file_paths(&nodes));
        let mut classifier = watch::Classifier::new(root.clone());
        classifier.set_files(&files, truncated);
        let items: Vec<TreeItem> = nodes.into_iter().map(|n| tree_item(n, &|_| false)).collect();
        let all = cx.new(|cx| TreeState::new(cx).items(items));
        let changed_tree = cx.new(|cx| TreeState::new(cx));
        let trees = [all, changed_tree];
        let (pane, mut subscriptions) = FilePane::new(window, cx, |this: &mut Self| &mut this.pane);
        // The breadcrumb follows the cursor.
        subscriptions.push(cx.observe_in(&pane.editor, window, |this, _, _, cx| this.refresh_breadcrumb(cx)));
        // ⌘-hover underlines a name with a known definition; ⌘-click goes there.
        let view = cx.weak_entity();
        pane.editor.update(cx, |editor, _| {
            let lsp = editor.lsp_mut();
            lsp.definition_provider = Some(Rc::new(Definitions { view: view.clone() }));
            lsp.show_document = Some(Rc::new(move |_, window, cx| {
                // The editor is being updated: go once it is done.
                let view = view.clone();
                window.defer(cx, move |window, cx| {
                    let _ = view.update(cx, |view, cx| view.follow_hovered(window, cx));
                });
                true
            }));
        });
        // Arrow keys work immediately, starting from the first row.
        trees[ALL_FILES].update(cx, |tree, cx| tree.set_selected_index(Some(0), cx));

        let dir_status: SharedString = status.into();
        let split = cx.new(|_| ResizableState::default());
        // `open_dir_window` sets the saved width before building the view.
        let tree_width = saved_tree_width(cx);
        let mut view = Self {
            trees,
            mode: ALL_FILES,
            marks: Rc::default(),
            changed_note: None,
            pane,
            open: None,
            message: Some(message.into()),
            image: None,
            status: dir_status.clone(),
            dir_status,
            load,
            reload,
            load_changed: changed,
            split,
            tree_width,
            editor_tabs_width: Rc::default(),
            files,
            recent: Vec::new(),
            left_at: Default::default(),
            back: Vec::new(),
            forward: Vec::new(),
            quick_open: None,
            find: None,
            symbols_reading: None,
            breadcrumb: SharedString::default(),
            branch: SharedString::default(),
            breadcrumb_at: None,
            index: None,
            index_stale: false,
            index_reading: None,
            definition_wanted: None,
            hovered: None,
            terminal: None,
            show_terminal: false,
            _watch: Self::watch(root.clone(), window, cx),
            loading: None,
            changed_reading: None,
            relisting: None,
            root,
            classifier,
            _subscriptions: subscriptions,
        };
        // `codey FILE` or `--diff`: the file shown (as a diff with `--diff`),
        // at its `--line` if any, selected in the tree and given the keys.
        let focus = match start {
            Some(Start { path, file, diff }) => {
                let line = file.initial_line;
                view.show_start(path.into(), Ok(file), line, diff, window, cx)
            }
            None => view.trees[ALL_FILES].focus_handle(cx),
        };
        window.defer(cx, move |window, cx| focus.focus(window, cx));
        view
    }

    /// Show a file asked for from outside (the command line, Finder):
    /// selected in the tree, at `line`, as a diff with `diff`. Returns what
    /// should get the keys.
    fn show_start(
        &mut self,
        id: SharedString,
        loaded: Result<ViewerConfig, LoadError>,
        line: Option<u32>,
        diff: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.pane.diff_on = diff;
        let line = match &loaded {
            Ok(file) => line.map(|line| line.min(file.line_count.max(1) as u32)),
            Err(_) => None,
        };
        self.show_loaded(id.clone(), loaded, false, window, cx);
        self.select_in_tree(&id, cx);
        if let Some(line) = line {
            // In the diff pane too, if it's shown (a window brought back at launch).
            self.pane.place(line as usize - 1, 0, LINE_CONTEXT_ABOVE as f64, window, cx);
        }
        if self.no_editor() { self.trees[self.mode].focus_handle(cx) } else { self.pane.focus_handle(cx) }
    }

    /// What the list of open windows keeps of this one: the open file, the
    /// cursor's 1-based line (with the window to ask), and whether the diff
    /// pane is on.
    pub(super) fn session_place(&self, window: Option<&Window>, cx: &App) -> (Option<String>, Option<u32>, bool) {
        let file = self.open.as_ref().map(|f| f.to_string());
        let line = window.filter(|_| file.is_some()).map(|window| self.pane.cursor_line(window, cx).0 as u32 + 1);
        (file, line, self.pane.diff_on)
    }

    /// The app was asked for a file in this window's folder.
    pub(super) fn show_request(&mut self, rel: &str, line: Option<u32>, diff: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.load_then(rel.to_string().into(), window, cx, move |view, id, loaded, window, cx| {
            view.record_jump(window, cx);
            let focus = view.show_start(id, loaded, line, diff, window, cx);
            focus.focus(window, cx);
        });
    }

    /// Read `id` in the background, then hand what was read to `then`, unless
    /// another file was asked for meanwhile.
    fn load_then(
        &mut self,
        id: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, SharedString, Result<ViewerConfig, LoadError>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let load = self.load.clone();
        let path = id.to_string();
        self.loading = Some(cx.spawn_in(window, async move |this, cx| {
            let loaded = cx.background_spawn(async move { load(&path) }).await;
            let _ = this.update_in(cx, |view, window, cx| then(view, id, loaded, window, cx));
        }));
    }

    /// Select `id` in the shown list, expanding the directories above it.
    fn select_in_tree(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.trees[self.mode].update(cx, |tree, cx| {
            tree.reveal_item(id, ScrollStrategy::Center, cx);
            if let Some(ix) = tree.index_of(id) {
                tree.set_selected_index(Some(ix), cx);
            }
        });
    }

    /// Show one of the two lists and give it the keyboard. The changed list is
    /// read again every time it is shown, in the background: the list shown
    /// until then is the one the watcher keeps.
    fn set_mode(&mut self, mode: usize, window: &mut Window, cx: &mut Context<Self>) {
        if mode == CHANGED_FILES {
            let load_changed = self.load_changed.clone();
            self.changed_reading = Some(cx.spawn(async move |this, cx| {
                let changed = cx.background_spawn(async move { load_changed() }).await;
                let _ = this.update(cx, |view, cx| {
                    view.apply_changed(changed, false, cx);
                    view.select_open(CHANGED_FILES, cx);
                });
            }));
        }
        self.mode = mode;
        self.select_open(mode, cx);
        self.trees[mode].update(cx, |tree, cx| tree.focus(window, cx));
        cx.notify();
    }

    /// Keep the shown file selected where list `mode` has it.
    fn select_open(&mut self, mode: usize, cx: &mut Context<Self>) {
        if let Some(open) = self.open.clone() {
            self.trees[mode].update(cx, |tree, cx| {
                tree.reveal_item(&open, ScrollStrategy::Center, cx);
                if let Some(ix) = tree.index_of(&open) {
                    tree.set_selected_index(Some(ix), cx);
                }
            });
        }
    }

    /// Select row `ix` of the shown list and scroll it into view.
    fn select_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.trees[self.mode].update(cx, |tree, cx| {
            tree.set_selected_index(Some(ix), cx);
            tree.scroll_to_item(ix, ScrollStrategy::Center);
        });
    }

    /// Move the selection one row down or up, stopping at the last and first rows.
    fn move_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        self.trees[self.mode].update(cx, |tree, cx| {
            let Some(last) = row_count(tree).checked_sub(1) else { return };
            let ix = match tree.selected_index() {
                Some(ix) if down => (ix + 1).min(last),
                Some(ix) => ix.saturating_sub(1),
                None => 0,
            };
            tree.set_selected_index(Some(ix), cx);
            // Scroll only as far as it takes to show the row, as the tree's own keys do.
            tree.scroll_to_item(ix, if down { ScrollStrategy::Bottom } else { ScrollStrategy::Top });
        });
    }

    /// ⌃D / ⌃U: scroll the list by half the rows it shows and move the selection
    /// as many rows, as vi (and NERDTree) do. At either end, where the list can't
    /// scroll any further, the selection still moves, stopping at the first and
    /// last rows.
    fn tree_half_page(&mut self, down: bool, cx: &mut Context<Self>) {
        self.trees[self.mode].update(cx, |tree, cx| {
            let Some(last) = row_count(tree).checked_sub(1) else { return };
            let handle = tree.scroll_handle().0.borrow().base_handle.clone();
            // The list's own size as last laid out (not one row's, despite the name).
            let height = tree.scroll_handle().0.borrow().last_item_size.map_or(px(0.), |size| size.item.height);
            let row = TREE_ROW_HEIGHT;
            let step = ((height / row).floor() as usize / 2).max(1);
            let ix = match tree.selected_index() {
                Some(ix) if down => (ix + step).min(last),
                Some(ix) => ix.saturating_sub(step),
                None => 0,
            };
            // The offset is negative going down the list.
            let offset = handle.offset();
            let bottom = handle.max_offset().y.abs();
            let top = if down { -offset.y + row * step as f32 } else { -offset.y - row * step as f32 };
            handle.set_offset(point(offset.x, -top.clamp(px(0.), bottom)));
            tree.set_selected_index(Some(ix), cx);
            // Only moves the view if the row is still off screen (a selection that was).
            tree.scroll_to_item(ix, ScrollStrategy::Nearest);
        });
    }

    fn tree_half_page_down(&mut self, _: &TreeHalfPageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.tree_half_page(true, cx);
    }

    fn tree_half_page_up(&mut self, _: &TreeHalfPageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.tree_half_page(false, cx);
    }

    fn tree_down(&mut self, _: &TreeDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(true, cx);
    }

    fn tree_up(&mut self, _: &TreeUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(false, cx);
    }

    /// `o` / Enter: expand or collapse a directory; open a file and go to it.
    fn tree_open(&mut self, _: &TreeOpen, window: &mut Window, cx: &mut Context<Self>) {
        self.open_selected(true, window, cx);
    }

    /// `g o`: like `o`, but the tree keeps the keyboard.
    fn tree_preview(&mut self, _: &TreePreview, window: &mut Window, cx: &mut Context<Self>) {
        self.open_selected(false, window, cx);
    }

    fn open_selected(&mut self, go_to_file: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected_file(cx) {
            self.show_file(id, window, cx, move |view, window, cx| {
                // A file that can't be shown has no editor to go to.
                if go_to_file && !view.no_editor() {
                    view.focus_code(window, cx);
                }
            });
            return;
        }
        let expanded = self.trees[self.mode].read(cx).selected_entry().map(|e| e.is_expanded());
        // The tree only expands and collapses through its own arrow-key actions.
        match expanded {
            Some(true) => window.dispatch_action(Box::new(SelectLeft), cx),
            Some(false) => window.dispatch_action(Box::new(SelectRight), cx),
            None => {}
        }
    }

    /// `p`: select the directory holding the selected row.
    fn tree_parent(&mut self, _: &TreeParent, _: &mut Window, cx: &mut Context<Self>) {
        let tree = self.trees[self.mode].read(cx);
        if let Some(parent) = tree.selected_index().and_then(|ix| parent_row(tree, ix)) {
            self.select_row(parent, cx);
        }
    }

    /// `x`: select the directory holding the selected row and collapse it.
    fn tree_close_parent(&mut self, _: &TreeCloseParent, window: &mut Window, cx: &mut Context<Self>) {
        let tree = self.trees[self.mode].read(cx);
        if let Some(parent) = tree.selected_index().and_then(|ix| parent_row(tree, ix)) {
            self.select_row(parent, cx);
            window.dispatch_action(Box::new(SelectLeft), cx);
        }
    }

    fn tree_first(&mut self, _: &TreeFirst, _: &mut Window, cx: &mut Context<Self>) {
        if row_count(self.trees[self.mode].read(cx)) > 0 {
            self.select_row(0, cx);
        }
    }

    fn tree_last(&mut self, _: &TreeLast, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(last) = row_count(self.trees[self.mode].read(cx)).checked_sub(1) {
            self.select_row(last, cx);
        }
    }

    /// `R`: read the shown list again, in the background. The all-files list
    /// keeps its open directories and its selection where they still exist.
    fn tree_refresh(&mut self, _: &TreeRefresh, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == CHANGED_FILES {
            return self.set_mode(CHANGED_FILES, window, cx);
        }
        let reload = self.reload.clone();
        self.relisting = Some(cx.spawn(async move |this, cx| {
            let listing = cx.background_spawn(async move { reload() }).await;
            let _ = this.update(cx, |view, cx| match listing {
                Ok(listing) => {
                    view.apply_listing(listing, cx);
                }
                Err(err) => {
                    view.status = format!("codey: {err}").into();
                    cx.notify();
                }
            });
        }));
    }

    /// Show the changed list `changed` read from git. With `keep` (the
    /// watcher), directories closed by hand stay closed and the selection
    /// stays on its file; otherwise every directory is open and the first row
    /// selected. Unchanged with `keep`, nothing happens.
    fn apply_changed(&mut self, changed: Result<dir::Changed, GitError>, keep: bool, cx: &mut Context<Self>) {
        let (nodes, marks, note) = match changed {
            Ok(changed) if changed.nodes.is_empty() => (Vec::new(), Default::default(), Some("No changes".to_string())),
            Ok(changed) => (changed.nodes, changed.marks, None),
            Err(err) => (Vec::new(), Default::default(), Some(capitalize(&err.to_string()))),
        };
        let note = note.map(SharedString::from);
        if keep && *self.marks == marks && self.changed_note == note {
            return;
        }
        let (closed, selected) = if keep {
            let tree = self.trees[CHANGED_FILES].read(cx);
            let closed: std::collections::HashSet<SharedString> = (0..row_count(tree))
                .filter_map(|i| tree.entry(i))
                .filter(|e| e.is_folder() && !e.is_expanded())
                .map(|e| e.item().id.clone())
                .collect();
            (closed, tree.selected_entry().map(|e| e.item().id.clone()))
        } else {
            Default::default()
        };
        // Changed lists are short, so every directory starts open.
        let items: Vec<TreeItem> = nodes.into_iter().map(|n| tree_item(n, &|path| !closed.contains(path))).collect();
        self.marks = Rc::new(marks);
        self.changed_note = note;
        let open = self.open.clone();
        self.trees[CHANGED_FILES].update(cx, |tree, cx| {
            tree.set_items(items, cx);
            // The selected file, else the open one (it may have just come back).
            let ix = [selected, open].into_iter().flatten().find_map(|id| tree.index_of(&id)).unwrap_or(0);
            tree.set_selected_index(Some(ix), cx);
        });
        cx.notify();
    }

    /// Show `listing` in the All list, keeping its open directories and its
    /// selection where they still exist. False if it lists the same files.
    fn apply_listing(&mut self, listing: Relisting, cx: &mut Context<Self>) -> bool {
        let Relisting { nodes, status, truncated } = listing;
        let paths = dir::file_paths(&nodes);
        if paths == *self.files {
            return false;
        }
        self.classifier.set_files(&paths, truncated);
        let tree = self.trees[ALL_FILES].read(cx);
        let open: std::collections::HashSet<SharedString> = (0..row_count(tree))
            .filter_map(|i| tree.entry(i))
            .filter(|e| e.is_folder() && e.is_expanded())
            .map(|e| e.item().id.clone())
            .collect();
        let selected = tree.selected_entry().map(|e| e.item().id.clone());
        self.files = Rc::new(paths);
        let items: Vec<TreeItem> = nodes.into_iter().map(|n| tree_item(n, &|path| open.contains(path))).collect();
        self.trees[ALL_FILES].update(cx, |tree, cx| {
            tree.set_items(items, cx);
            let ix = selected.and_then(|id| tree.index_of(&id)).unwrap_or(0);
            tree.set_selected_index(Some(ix), cx);
        });
        // The status bar shows the file count only while no file is shown.
        let status: SharedString = status.into();
        if self.status == self.dir_status {
            self.status = status.clone();
        }
        self.dir_status = status;
        cx.notify();
        true
    }

    /// Watch the directory, and the git directory when outside it, and keep
    /// the window up to date: the open file, the All list, and the changed
    /// files with their letters. git and file reads run off the main thread.
    fn watch(root: std::path::PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            let git_root = root.clone();
            let (git_dir, ignored, branch) = cx
                .background_spawn(async move {
                    let git_dir = git::git_dir(&git_root).ok();
                    let ignored = if git_dir.is_some() { git::ignored_dirs(&git_root).unwrap_or_default() } else { Vec::new() };
                    let branch = git_dir.as_deref().and_then(git::head_label);
                    (git_dir, ignored, branch)
                })
                .await;
            if this.update(cx, |view, cx| view.set_branch(branch, cx)).is_err() {
                return;
            }
            // Without a watcher the window works as before: R and ⌘0 refresh.
            let Ok((_watcher, mut events)) = watch::start(&root, git_dir.as_deref()) else { return };
            let in_git = git_dir.is_some();
            if this.update(cx, |view, _| view.classifier.set_git(git_dir, ignored)).is_err() {
                return;
            }
            // The change letters for the All list, off the main thread so a
            // large repository doesn't hold up the window. The watcher is already
            // running, so changes made meanwhile wait in `events`.
            if in_git {
                let Ok(load_changed) = this.update(cx, |view, _| view.load_changed.clone()) else { return };
                let changed = cx.background_spawn(async move { load_changed() }).await;
                if this.update(cx, |view, cx| view.apply_changed(changed, true, cx)).is_err() {
                    return;
                }
            }
            while let Some(first) = events.next().await {
                cx.background_executor().timer(WATCH_DEBOUNCE).await;
                let mut batches = vec![first];
                while let Ok(batch) = events.try_recv() {
                    batches.push(batch);
                }
                let Ok(effect) = this.update(cx, |view, _| view.classify(batches)) else { return };
                if effect.any() && Self::catch_up(&this, effect, cx).await.is_err() {
                    return; // The window is gone.
                }
            }
        })
    }

    fn classify(&mut self, batches: Vec<watch::Batch>) -> watch::Effect {
        let open = self.open.clone();
        let mut seen = std::collections::HashSet::new();
        let mut effect = watch::Effect::default();
        for batch in batches {
            let paths = match batch {
                watch::Batch::Rescan => {
                    self.index_stale = true;
                    return watch::Effect::ALL;
                }
                watch::Batch::Paths(paths) => paths,
            };
            for path in paths {
                if seen.insert(path.clone()) {
                    effect |= self.classifier.classify(&path, open.as_deref());
                }
            }
        }
        self.index_stale |= effect.any();
        effect
    }

    /// Bring what `effect` names up to date, reading in the background.
    async fn catch_up(this: &WeakEntity<Self>, effect: watch::Effect, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
        // Outside git there are no letters to keep up, only the list's note.
        let (load, reload, load_changed, open, changed_wanted) = this.update(cx, |view, _| {
            let wanted = view.mode == CHANGED_FILES || view.classifier.git_dir().is_some();
            (view.load.clone(), view.reload.clone(), view.load_changed.clone(), view.open.clone(), wanted)
        })?;
        if effect.tree {
            let listing = cx.background_spawn(async move { reload() }).await;
            // A failure keeps the old list; R says why.
            let changed = match listing {
                Ok(listing) => this.update(cx, |view, cx| view.apply_listing(listing, cx))?,
                Err(_) => true,
            };
            let git_dir = this.update(cx, |view, _| {
                view.classifier.settle(changed);
                view.classifier.git_dir().is_some().then(|| view.root.clone())
            })?;
            // Nothing new listed: maybe a new ignored directory, such as a
            // first build's `target/`. Learn it, so its files pass unseen.
            if let (false, Some(root)) = (changed, git_dir)
                && let Ok(ignored) = cx.background_spawn(async move { git::ignored_dirs(&root) }).await
            {
                this.update(cx, |view, _| view.classifier.set_ignored(ignored))?;
            }
        }
        // Switching branches, or a rebase starting or ending, writes `HEAD`.
        if effect.changed
            && let Some(git_dir) = this.update(cx, |view, _| view.classifier.git_dir().map(std::path::Path::to_path_buf))?
        {
            let branch = cx.background_spawn(async move { git::head_label(&git_dir) }).await;
            this.update(cx, |view, cx| view.set_branch(branch, cx))?;
        }
        if effect.changed && changed_wanted {
            let changed = cx.background_spawn(async move { load_changed() }).await;
            this.update(cx, |view, cx| view.apply_changed(changed, true, cx))?;
        }
        if let (true, Some(id)) = (effect.file, open) {
            let path = id.to_string();
            let loaded = cx.background_spawn(async move { load(&path) }).await;
            this.update_in(cx, |view, window, cx| view.reload_open(id, loaded, window, cx))?;
        }
        Ok(())
    }

    fn set_branch(&mut self, branch: Option<String>, cx: &mut Context<Self>) {
        let branch: SharedString = branch.unwrap_or_default().into();
        if branch != self.branch {
            self.branch = branch;
            cx.notify();
        }
    }

    /// Show the open file `id` as read again from disk, if it is still open.
    /// A file that is gone keeps its text with a note in the status bar; one
    /// that can no longer be shown says why, as opening it would.
    fn reload_open(&mut self, id: SharedString, loaded: Result<ViewerConfig, LoadError>, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.as_ref() != Some(&id) {
            return;
        }
        match loaded {
            // An image is shown again whatever changed: the watcher saw
            // its bytes change.
            Ok(config) if config.image.is_some() || self.image.is_some() => {
                let image = config.image.clone();
                self.message = None;
                self.pane.load(config, false, window, cx);
                self.set_image(image, window, cx);
            }
            Ok(config) if self.message.is_none() => {
                if !self.pane.reload(config, window, cx) {
                    return;
                }
            }
            Ok(config) => {
                self.message = None;
                self.pane.load(config, false, window, cx);
            }
            Err(err) if err.is_not_found() => {
                if self.message.is_some() || self.pane.deleted {
                    return;
                }
                self.pane.deleted = true;
            }
            Err(err) => {
                self.set_image(None, window, cx);
                self.status = self.dir_status.clone();
                self.message = Some(format!("{id}: {err}").into());
                return cx.notify();
            }
        }
        self.read_symbols(window, cx);
        self.refresh_breadcrumb(cx);
        self.show_file_status(cx);
        cx.notify();
    }

    fn show_all_files(&mut self, _: &ShowAllFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(ALL_FILES, window, cx);
    }

    /// ⌘J: select the shown file in the shown list, expanding the directories
    /// above it, and give the list the keyboard. A file the list doesn't hold
    /// (an unchanged one in Changed) leaves the selection where it was.
    fn reveal_file(&mut self, _: &RevealFile, window: &mut Window, cx: &mut Context<Self>) {
        self.select_open(self.mode, cx);
        self.trees[self.mode].update(cx, |tree, cx| tree.focus(window, cx));
        cx.notify();
    }

    /// Pressed again while the changed list is up, this refreshes it.
    fn show_changed_files(&mut self, _: &ShowChangedFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(CHANGED_FILES, window, cx);
    }

    /// The path of the selected row, if it is a file.
    fn selected_file(&self, cx: &App) -> Option<SharedString> {
        self.trees[self.mode].read(cx).selected_entry().filter(|e| !e.is_folder()).map(|e| e.item().id.clone())
    }

    /// Open the file at `id` (relative to the directory), unless it's already
    /// the one open, then run `then`. The file is read in the background.
    /// Moving the selection never opens a file; `o`, Enter, `g o` and a click do.
    fn show_file(
        &mut self,
        id: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.show_code(window, cx);
        if self.open.as_ref() == Some(&id) {
            // Asking for the shown file again drops a slower read of another.
            self.loading = None;
            return then(self, window, cx);
        }
        self.load_then(id, window, cx, move |view, id, loaded, window, cx| {
            view.record_jump(window, cx);
            view.show_loaded(id, loaded, false, window, cx);
            then(view, window, cx);
        });
    }

    /// Show a file `load` has read, or why it couldn't. The diff pane, if
    /// shown, goes to its first change, or its last with `at_last_change`.
    fn show_loaded(
        &mut self,
        id: SharedString,
        loaded: Result<ViewerConfig, LoadError>,
        at_last_change: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(here) = self.here(window, cx).filter(|here| here.path != id) {
            self.left_at.insert(here.path.clone(), here);
        }
        self.show_code(window, cx);
        match loaded {
            Ok(config) => {
                let image = config.image.clone();
                self.message = None;
                self.pane.load(config, at_last_change, window, cx);
                self.set_image(image, window, cx);
                self.show_file_status(cx);
            }
            Err(err) => {
                self.set_image(None, window, cx);
                self.status = self.dir_status.clone();
                self.message = Some(format!("{id}: {err}").into());
            }
        }
        self.recent.retain(|path| *path != id);
        self.recent.insert(0, id.clone());
        self.recent.truncate(MAX_RECENT);
        let recent = &self.recent;
        self.left_at.retain(|path, _| recent.contains(path));
        self.open = Some(id);
        if self.message.is_none() {
            self.read_symbols(window, cx);
        }
        self.refresh_breadcrumb(cx);
        cx.notify();
    }

    /// The shown file's status, which changes with ⌘D.
    fn show_file_status(&mut self, cx: &mut Context<Self>) {
        if let Some(status) = self.pane.status(cx) {
            self.status = status;
        }
    }

    fn showing_file(&self) -> bool {
        self.open.is_some() && !self.no_editor()
    }

    /// The editor isn't shown: a message or an image stands in for it.
    pub(super) fn no_editor(&self) -> bool {
        self.message.is_some() || self.image.is_some()
    }

    /// Show `image` in place of the editor, or the editor again with `None`,
    /// freeing the picture shown before.
    fn set_image(&mut self, image: Option<crate::file::ImageFile>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(old) = self.image.take() {
            old.release(window, cx);
        }
        self.image = image.map(|file| ShownImage::new(file, window, cx, |view: &mut Self| &mut view.image));
    }

    /// ⌘T and Ctrl+`: the terminal tab, or back to the file.
    fn toggle_terminal(&mut self, _: &ToggleTerminal, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_terminal {
            self.focus_code(window, cx);
        } else {
            self.show_terminal(window, cx);
        }
    }

    /// Shows the terminal tab and gives it the keys, starting its shell the
    /// first time.
    fn show_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let terminal = match &self.terminal {
            Some(terminal) => terminal.clone(),
            None => match Shell::start(self.root.clone(), terminal::START_SIZE, terminal::START_CELL) {
                Ok(shell) => self.attach_terminal(shell, window, cx),
                Err(err) => {
                    self.status = format!("Can't start a shell: {err}").into();
                    cx.notify();
                    return;
                }
            },
        };
        self.show_terminal = true;
        let focus = terminal.read(cx).focus_handle().clone();
        focus.focus(window, cx);
        cx.notify();
    }

    /// Make `shell` this window's terminal tab.
    fn attach_terminal(&mut self, shell: Shell, window: &mut Window, cx: &mut Context<Self>) -> Entity<TerminalView> {
        let root = self.root.clone();
        let terminal = cx.new(|cx| TerminalView::new(root, shell, cx));
        // Redraw the tab's status mark when a program reports, not on every output.
        self._subscriptions.push(cx.subscribe(&terminal, |_, _, _: &StatusChanged, cx| cx.notify()));
        self._subscriptions.push(cx.subscribe_in(&terminal, window, |this, _, event, window, cx| match event {
            TerminalEvent::OpenLink(uri) => this.open_link(uri, window, cx),
        }));
        self.terminal = Some(terminal.clone());
        terminal
    }

    /// This window's terminal, to hand over across a restart: `None` without a running shell.
    #[cfg(unix)]
    pub(super) fn terminal_handoff(&self, cx: &App) -> Option<crate::restart::Terminal> {
        let (fd, pid, size) = self.terminal.as_ref()?.read(cx).handoff()?;
        Some(crate::restart::Terminal { dir: self.root.clone(), fd, pid, size, shown: self.show_terminal })
    }

    /// Take over the terminal the binary this one replaced handed over for
    /// this window, showing it if it was shown.
    #[cfg(unix)]
    pub(super) fn adopt_terminal(&mut self, handed: &crate::restart::Terminal, window: &mut Window, cx: &mut Context<Self>) {
        match Shell::adopt(handed.fd, handed.pid, handed.size) {
            Ok(shell) => {
                self.attach_terminal(shell, window, cx);
                if handed.shown {
                    self.show_terminal(window, cx);
                }
            }
            Err(err) => {
                self.status = format!("Can't take back the terminal: {err}").into();
                cx.notify();
            }
        }
    }

    /// A link ⌘-clicked in the terminal: a file under the listed directory
    /// opens in the Code tab, at its line if the link names one; anything else
    /// the system opens (a web page in the browser, a file elsewhere in its app).
    fn open_link(&mut self, uri: &str, window: &mut Window, cx: &mut Context<Self>) {
        match link::parse(uri) {
            Ok(link::Target::Web(url)) => cx.open_url(&url),
            Ok(link::Target::File { path, line, column: _ }) => {
                // The root is canonical, so the path must be too (a symlinked /tmp, say).
                let path = path.canonicalize().unwrap_or(path);
                let rel = path.strip_prefix(&self.root).ok().filter(|_| path.is_file()).and_then(|rel| rel.to_str());
                match rel {
                    Some(rel) => self.show_request(rel, line, false, window, cx),
                    None => cx.open_url(&link::file_url(&path)),
                }
            }
            Err(scheme) => {
                self.status = match scheme.as_str() {
                    "" | "file" => format!("Can't open the link {uri}").into(),
                    _ => format!("Can't open {scheme}: links").into(),
                };
                cx.notify();
            }
        }
    }

    /// Shows the Code tab. If the hidden terminal had the keys, the file (or,
    /// without one, the tree) gets them.
    fn show_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_terminal {
            return;
        }
        self.show_terminal = false;
        let terminal_focused = self.terminal.as_ref().is_some_and(|t| t.read(cx).focus_handle().contains_focused(window, cx));
        if terminal_focused {
            if !self.no_editor() && self.open.is_some() {
                self.pane.focus(window, cx);
            } else {
                self.trees[self.mode].update(cx, |tree, cx| tree.focus(window, cx));
            }
        }
        cx.notify();
    }

    /// Gives the file the keys, showing the Code tab: whatever goes to the
    /// code goes through here.
    fn focus_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_code(window, cx);
        if !self.no_editor() && self.open.is_some() {
            self.pane.focus(window, cx);
        }
    }

    /// ⌘G: lists the scripts to run, or gives the list the keys again if it
    /// is shown. Enter runs the selected one (`run`).
    fn choose_script(&mut self, _: &RunScript, window: &mut Window, cx: &mut Context<Self>) {
        if self.refocus_panel(PanelKind::Scripts, window, cx) {
            return;
        }
        let scripts = run::SCRIPTS.iter().map(|&s| SharedString::from(s)).collect();
        let view = cx.new(|cx| QuickOpen::scripts(scripts, window, cx));
        self.show_panel(view, PanelKind::Scripts, window, cx);
    }

    /// Runs `script` in the listed directory, in the background, and says in
    /// the status bar how it went. Its output isn't shown: it starts an app
    /// and returns.
    pub(super) fn run(&mut self, script: SharedString, cx: &mut Context<Self>) {
        let root = self.root.clone();
        self.status = format!("Running {script}…").into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let name = script.clone();
            let outcome = cx.background_spawn(async move { run::run(&root, &name) }).await;
            let _ = this.update(cx, |view, cx| {
                view.status = outcome.status(&script).into();
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_diff(&mut self, _: &ToggleDiff, window: &mut Window, cx: &mut Context<Self>) {
        self.show_code(window, cx);
        if self.showing_file() {
            self.pane.toggle(window, cx);
            self.show_file_status(cx);
            cx.notify();
        }
    }

    /// F7 / Shift+F7: the next or previous change in the open file, else the
    /// first change of the next changed file (or the last of the previous
    /// one). Also gives the file the keys, so the cursor shows where it went.
    fn change(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.showing_file() && self.pane.change(down, window, cx) {
            self.focus_code(window, cx);
            return;
        }
        self.step_file(down, !down, window, cx);
    }

    /// vi n / N (`reverse`): the next match, or in the diff pane with no
    /// search showing, the next change, as F7 / Shift+F7.
    fn search_next(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.pane.n_steps_changes(window, cx) {
            self.change(!reverse, window, cx);
        } else {
            self.pane.search_again(reverse, window, cx);
        }
    }

    /// Alt+F7 / Shift+Alt+F7: the next or previous changed file, at its first change.
    fn next_file(&mut self, _: &NextFile, window: &mut Window, cx: &mut Context<Self>) {
        self.step_file(true, false, window, cx);
    }

    fn previous_file(&mut self, _: &PreviousFile, window: &mut Window, cx: &mut Context<Self>) {
        self.step_file(false, false, window, cx);
    }

    /// Open the next (or previous) file of the changed list after the open
    /// one, at its first change or (`at_last_change`) its last.
    /// The search runs in the background, as a file load does.
    fn step_file(&mut self, down: bool, at_last_change: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (load, load_changed, open) = (self.load.clone(), self.load_changed.clone(), self.open.clone());
        self.loading = Some(cx.spawn_in(window, async move |this, cx| {
            let found = cx.background_spawn(async move { next_changed_file(&*load_changed, &*load, open.as_deref(), down) }).await;
            let Some((path, config)) = found else { return };
            let _ = this.update_in(cx, |view, window, cx| {
                let id = SharedString::from(path);
                view.record_jump(window, cx);
                view.show_loaded(id.clone(), Ok(config), at_last_change, window, cx);
                view.pane.place_on_change(!at_last_change, window, cx);
                view.select_in_tree(&id, cx);
                view.focus_code(window, cx);
            });
        }));
    }

    /// Escape in the tree: the keys go to the tab shown.
    fn focus_file(&mut self, _: &FocusFile, window: &mut Window, cx: &mut Context<Self>) {
        match &self.terminal {
            Some(terminal) if self.show_terminal => {
                let focus = terminal.read(cx).focus_handle().clone();
                focus.focus(window, cx);
            }
            _ if !self.no_editor() => self.pane.focus(window, cx),
            _ => {}
        }
    }

    fn close_window(&mut self, _: &CloseWindow, window: &mut Window, _: &mut Context<Self>) {
        window.remove_window();
    }

    fn minimize(&mut self, _: &Minimize, window: &mut Window, _: &mut Context<Self>) {
        window.minimize_window();
    }

    fn zoom(&mut self, _: &Zoom, window: &mut Window, _: &mut Context<Self>) {
        window.zoom_window();
    }

    fn vi(&mut self, cmd: ViScroll, window: &mut Window, cx: &mut Context<Self>) {
        self.pane.vi(cmd, window, cx);
    }

    fn word(&mut self, back: bool, big: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.pane.word(back, big, window, cx);
    }

    fn vertical(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.pane.vertical(down, window, cx);
    }

    fn line_edge(&mut self, end: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.pane.line_edge(end, window, cx);
    }
}

impl Render for DirView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let marks = self.marks.clone();
        let view = cx.entity().downgrade();
        let rows = tree(&self.trees[self.mode], move |ix, entry, _, _, cx| {
            // The same box for both, so a file's name lines up with its sibling directories'.
            let marker = div().flex_none().size_4().flex().items_center().justify_center().when(entry.is_folder(), |d| {
                let icon = if entry.is_expanded() { IconName::ChevronDown } else { IconName::ChevronRight };
                d.child(Icon::new(icon).small().text_color(cx.theme().muted_foreground))
            });
            let letter = marks.get(entry.item().id.as_ref()).copied();
            let mark =
                letter.map(|mark| div().flex_none().pr_2().text_xs().text_color(cx.theme().muted_foreground).child(mark.to_string()));
            // A deleted file is listed only to be looked at: dimmed and struck through.
            let gone = letter == Some('D');
            let name = div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(gone, |d| d.line_through().text_color(cx.theme().muted_foreground))
                .child(entry.item().label.clone());
            let row = ListItem::new(ix)
                .h(TREE_ROW_HEIGHT)
                .py_0()
                .pl(TREE_PADDING_LEFT + TREE_INDENT * entry.depth() as f32)
                .child(h_flex().gap_1p5().text_size(TREE_FONT_SIZE).child(marker).child(name).children(mark));
            if entry.is_folder() {
                return row;
            }
            // Clicking a file opens it. The tree itself selects the row and keeps the keyboard.
            let (view, id) = (view.clone(), entry.item().id.clone());
            row.on_click(move |_, window, cx| {
                let _ = view.update(cx, |this, cx| this.show_file(id.clone(), window, cx, |_, _, _| {}));
            })
        })
        .scroll_bounce(false);

        // Two equal halves across the panel, the shown one underlined.
        let tabs = TabBar::new("tree-mode")
            .underline()
            .w_full()
            .small()
            .selected_index(self.mode)
            .on_click(cx.listener(|this, mode: &usize, window, cx| this.set_mode(*mode, window, cx)))
            .child(Tab::new().label("All").flex_1())
            .child(Tab::new().label("Changed").flex_1());
        // The tree is drawn even when a note stands in for an empty list: it holds
        // the keyboard focus, and keys reach this view only through a drawn element.
        let note = self
            .changed_note
            .clone()
            .filter(|_| self.mode == CHANGED_FILES)
            .map(|note| div().flex_none().p_3().text_sm().text_color(theme.muted_foreground).child(note));
        let list = v_flex().size_full().children(note).child(div().flex_1().min_h_0().child(rows));

        let file = match &self.message {
            Some(message) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(message.clone())
                .into_any_element(),
            None => match &self.image {
                Some(image) => image.element(theme),
                None => self.pane.element(cx),
            },
        };
        let file = match (&self.terminal, self.show_terminal) {
            (Some(terminal), true) => terminal.clone().into_any_element(),
            _ => file,
        };
        // Code and Terminal, above whichever is shown.
        let code_label: SharedString = self
            .open
            .as_ref()
            .filter(|_| self.message.is_none())
            .map_or_else(|| "Code".into(), |open| open.rsplit('/').next().unwrap_or(open).to_string().into());
        // The window title a program in the terminal set (OSC 0/2), else "Terminal".
        let terminal_label: SharedString =
            self.terminal.as_ref().and_then(|t| t.read(cx).title().cloned()).unwrap_or_else(|| "Terminal".into());
        // A dot after "Terminal" for what a program in it reported (OSC 7501).
        let terminal_mark = self.terminal.as_ref().and_then(|t| t.read(cx).status().map(|r| r.state)).and_then(|state| {
            let theme = cx.theme();
            let color = match state {
                program_status::State::Idle => return None,
                program_status::State::Working => theme.muted_foreground,
                program_status::State::Blocked => theme.warning,
                program_status::State::Done => theme.success,
                program_status::State::Error => theme.danger,
            };
            Some(div().size(px(7.)).rounded_full().bg(color))
        });
        // Two equal halves across the file's width, the shown one underlined. The
        // cap keeps a long file name to its half, ending it in an ellipsis; before
        // the bar's first frame it is the whole window.
        let tabs_width = self.editor_tabs_width.get();
        let tab_max = if tabs_width > px(0.) { (tabs_width - EDITOR_TAB_GAP) / 2. } else { window.viewport_size().width };
        let editor_tabs = TabBar::new("editor-tabs")
            .underline()
            .w_full()
            .small()
            .max_width(tab_max)
            .selected_index(self.show_terminal as usize)
            .on_click(cx.listener(|this, ix: &usize, window, cx| {
                if *ix == 1 {
                    this.show_terminal(window, cx);
                } else {
                    this.focus_code(window, cx);
                }
            }))
            .child(Tab::new().label(code_label).flex_1().min_w_0())
            .child(Tab::new().label(terminal_label).flex_1().min_w_0().when_some(terminal_mark, |tab, mark| tab.suffix(mark)));

        // Quick open floats over the top of the window, centred, with a 16 px
        // margin when the window is narrower than the panel.
        let quick_open = self.quick_open.as_ref().map(|panel| {
            div().absolute().top(px(60.)).left_0().right_0().flex().justify_center().px_4().child(
                div()
                    .w_full()
                    .max_w(quick_open::PANEL_WIDTH)
                    .track_focus(&panel.focus)
                    .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_quick_open(false, window, cx)))
                    .child(panel.view.clone()),
            )
        });

        // Find in Files floats the same way, larger, leaving a margin of the
        // window around it.
        let find = self.find.as_ref().map(|panel| {
            div().absolute().top(px(40.)).bottom(px(40.)).left_0().right_0().flex().justify_center().px_4().child(
                div()
                    .w_full()
                    .h_full()
                    .max_w(find_in_files::PANEL_WIDTH)
                    .track_focus(&panel.focus)
                    .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_find(false, window, cx)))
                    .child(panel.view.clone()),
            )
        });

        v_flex()
            .key_context(KEY_CONTEXT)
            .size_full()
            .relative()
            .on_action(cx.listener(Self::close_window))
            .on_action(cx.listener(Self::find_in_files))
            .on_action(cx.listener(Self::minimize))
            .on_action(cx.listener(Self::zoom))
            .on_action(cx.listener(Self::go_to_file))
            .on_action(cx.listener(Self::go_to_symbol))
            .on_action(cx.listener(Self::go_to_repository_symbol))
            .on_action(cx.listener(Self::jump_to_definition))
            .on_action(cx.listener(Self::navigate_back))
            .on_action(cx.listener(Self::navigate_forward))
            .on_action(cx.listener(Self::last_file))
            .on_action(cx.listener(Self::show_all_files))
            .on_action(cx.listener(Self::reveal_file))
            .on_action(cx.listener(Self::show_changed_files))
            .on_action(cx.listener(Self::focus_file))
            .on_action(cx.listener(Self::tree_down))
            .on_action(cx.listener(Self::tree_half_page_down))
            .on_action(cx.listener(Self::tree_half_page_up))
            .on_action(cx.listener(Self::tree_up))
            .on_action(cx.listener(Self::tree_open))
            .on_action(cx.listener(Self::tree_preview))
            .on_action(cx.listener(Self::tree_parent))
            .on_action(cx.listener(Self::tree_close_parent))
            .on_action(cx.listener(Self::tree_first))
            .on_action(cx.listener(Self::tree_last))
            .on_action(cx.listener(Self::tree_refresh))
            .on_action(cx.listener(Self::toggle_diff))
            .on_action(cx.listener(Self::choose_script))
            .on_action(cx.listener(Self::toggle_terminal))
            .on_action(cx.listener(Self::next_file))
            .on_action(cx.listener(Self::previous_file))
            .on_action(cx.listener(|this, _: &ScrollLineDown, w, cx| this.vi(ViScroll::Line { down: true }, w, cx)))
            .on_action(cx.listener(|this, _: &ScrollLineUp, w, cx| this.vi(ViScroll::Line { down: false }, w, cx)))
            .on_action(cx.listener(|this, _: &HalfPageDown, w, cx| this.vi(ViScroll::HalfPage { down: true }, w, cx)))
            .on_action(cx.listener(|this, _: &HalfPageUp, w, cx| this.vi(ViScroll::HalfPage { down: false }, w, cx)))
            .on_action(cx.listener(|this, _: &WordForward, w, cx| this.word(false, false, w, cx)))
            .on_action(cx.listener(|this, _: &BigWordForward, w, cx| this.word(false, true, w, cx)))
            .on_action(cx.listener(|this, _: &WordBackward, w, cx| this.word(true, false, w, cx)))
            .on_action(cx.listener(|this, _: &BigWordBackward, w, cx| this.word(true, true, w, cx)))
            .on_action(cx.listener(|this, _: &CursorDown, w, cx| this.vertical(true, w, cx)))
            .on_action(cx.listener(|this, _: &CursorUp, w, cx| this.vertical(false, w, cx)))
            .on_action(cx.listener(|this, _: &LineStart, w, cx| this.line_edge(false, w, cx)))
            .on_action(cx.listener(|this, _: &LineEnd, w, cx| this.line_edge(true, w, cx)))
            .on_action(cx.listener(|this, _: &SearchWordForward, w, cx| this.pane.search_keyword(true, w, cx)))
            .on_action(cx.listener(|this, _: &SearchWordBackward, w, cx| this.pane.search_keyword(false, w, cx)))
            .on_action(cx.listener(|this, _: &SearchNext, w, cx| this.search_next(false, w, cx)))
            .on_action(cx.listener(|this, _: &SearchPrevious, w, cx| this.search_next(true, w, cx)))
            .on_action(cx.listener(|this, _: &SlashFind, w, cx| this.pane.open_find(w, cx)))
            .on_action(cx.listener(|this, _: &Find, w, cx| this.pane.open_find(w, cx)))
            .on_action(cx.listener(|this, _: &FindEnter, w, cx| this.pane.find_enter(w, cx)))
            // The editor passes Escape on when it has nothing of its own to close.
            .on_action(cx.listener(|this, _: &Escape, _, cx| this.pane.clear_search(cx)))
            .on_action(cx.listener(|this, _: &NextChange, w, cx| this.change(true, w, cx)))
            .on_action(cx.listener(|this, _: &PreviousChange, w, cx| this.change(false, w, cx)))
            .child(
                div().flex_1().min_h_0().w_full().child(
                    h_resizable("dir-split")
                        .with_state(&self.split)
                        .child(
                            resizable_panel().size(self.tree_width).size_range(px(state::TREE_MIN)..px(state::TREE_MAX)).fixed().child(
                                v_flex()
                                    .size_full()
                                    .bg(theme.sidebar)
                                    .child(div().flex_none().p_1().child(tabs))
                                    .child(div().flex_1().min_h_0().child(list)),
                            ),
                        )
                        .child(
                            resizable_panel().child(
                                v_flex()
                                    .size_full()
                                    .child(div().flex_none().p_1().child({
                                        let (measured, view) = (self.editor_tabs_width.clone(), cx.entity().downgrade());
                                        div().w_full().child(editor_tabs).on_prepaint(move |bounds, window, _| {
                                            // A new width (a resized window or tree) caps the tabs on the next frame.
                                            if measured.replace(bounds.size.width) != bounds.size.width {
                                                window.on_next_frame(move |_, cx| {
                                                    let _ = view.update(cx, |_, cx| cx.notify());
                                                });
                                            }
                                        })
                                    }))
                                    .child(div().flex_1().min_h_0().child(file)),
                            ),
                        ),
                ),
            )
            .child({
                // With the terminal in front, the last thing its program said it was doing (OSC 7501's msg).
                let left = if self.show_terminal {
                    let doing = self.terminal.as_ref().and_then(|t| t.read(cx).message().cloned()).unwrap_or_default();
                    // A long message is cut short rather than pushing the right end out.
                    div().min_w_0().truncate().text_xs().child(doing)
                } else {
                    div().flex_none().text_xs().child(self.status.clone())
                };
                let bar = StatusBar::new().left(left);
                // The editor's cursor isn't the diff pane's, so the breadcrumb
                // shows with the editor only.
                let bar = if self.breadcrumb.is_empty() || self.pane.showing_diff() {
                    bar
                } else {
                    bar.right(div().min_w_0().truncate().text_xs().child(self.breadcrumb.clone()))
                };
                if self.branch.is_empty() {
                    bar
                } else {
                    // A rule sets it apart from the breadcrumb.
                    let rule = cx.theme().status_bar_border;
                    bar.right(div().flex_none().pl_2().border_l_1().border_color(rule).text_xs().child(self.branch.clone()))
                }
            })
            .children(quick_open)
            .children(find)
    }
}
