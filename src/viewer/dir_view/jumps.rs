//! Jumps in a `DirView`: quick open, Go to Symbol, go to definition, back
//! and forward, and Ctrl+Tab.

use super::*;

impl DirView {
    /// Where the cursor is in the shown file, if one is shown.
    pub(super) fn here(&self, window: &Window, cx: &App) -> Option<Place> {
        let path = self.open.clone().filter(|_| self.showing_file())?;
        let (line, column, from_top) = self.pane.cursor_line(window, cx);
        Some(Place { path, line, column, from_top })
    }

    /// About to jump elsewhere: keep where the cursor is for ⌘[. A new jump
    /// forgets the places ⌘[ left.
    pub(super) fn record_jump(&mut self, window: &Window, cx: &App) {
        let Some(here) = self.here(window, cx) else { return };
        self.forward.clear();
        push_place(&mut self.back, here);
    }

    /// ⌘[ / ⌘]: go to the last place in `back` (or `forward`), keeping this
    /// one in the other, so the other key comes back here.
    fn navigate(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let here = self.here(window, cx);
        let (from, to) = if back { (&mut self.back, &mut self.forward) } else { (&mut self.forward, &mut self.back) };
        // A place the cursor is already at is no step at all.
        let place = loop {
            let Some(place) = from.pop() else { return };
            if !here.as_ref().is_some_and(|h| h.same_as(&place)) {
                break place;
            }
        };
        if let Some(here) = here {
            push_place(to, here);
        }
        self.close_quick_open(true, window, cx);
        if self.open.as_ref() == Some(&place.path) && self.showing_file() {
            self.loading = None;
            return self.arrive(place, window, cx);
        }
        self.load_then(place.path.clone(), window, cx, move |view, id, loaded, window, cx| {
            view.show_loaded(id.clone(), loaded, false, window, cx);
            view.select_in_tree(&id, cx);
            view.arrive(place, window, cx);
        });
    }

    /// Put the cursor at `place` in the shown file and give it the keys, or
    /// give them to the tree if the file couldn't be shown.
    fn arrive(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        if self.message.is_some() {
            self.trees[self.mode].update(cx, |tree, cx| tree.focus(window, cx));
            return;
        }
        self.pane.place(place.line, place.column, place.from_top, window, cx);
        self.focus_code(window, cx);
    }

    pub(super) fn navigate_back(&mut self, _: &NavigateBack, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(true, window, cx);
    }

    pub(super) fn navigate_forward(&mut self, _: &NavigateForward, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(false, window, cx);
    }

    /// Open `path`, select it in the tree, and give it the keys (the tree
    /// keeps them if it can't be shown), as quick open's Enter does.
    /// With `place`, the cursor goes there.
    fn go_to_path(&mut self, path: SharedString, place: Option<Place>, window: &mut Window, cx: &mut Context<Self>) {
        // Keys typed while the file is read go where they went before quick open.
        self.close_quick_open(true, window, cx);
        self.show_file(path.clone(), window, cx, move |view, window, cx| {
            view.select_in_tree(&path, cx);
            if view.message.is_some() {
                view.trees[view.mode].update(cx, |tree, cx| tree.focus(window, cx));
                return;
            }
            if let Some(place) = place {
                view.pane.place(place.line, place.column, place.from_top, window, cx);
            }
            view.focus_code(window, cx);
        });
    }

    /// Ctrl+Tab: the file opened before the shown one, so pressing it again
    /// comes back.
    pub(super) fn last_file(&mut self, _: &LastFile, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.recent.iter().find(|path| Some(*path) != self.open.as_ref()).cloned() else { return };
        let place = self.left_at.get(&path).cloned();
        self.go_to_path(path, place, window, cx);
    }

    /// ⌘O: show quick open, or give it the keys again if it is shown.
    pub(super) fn go_to_file(&mut self, _: &GoToFile, window: &mut Window, cx: &mut Context<Self>) {
        if self.refocus_panel(PanelKind::Files, window, cx) {
            return;
        }
        // The empty field lists the files opened before the shown one.
        let recent = self.recent.iter().filter(|path| Some(*path) != self.open.as_ref()).cloned().collect();
        let view = cx.new(|cx| QuickOpen::new(self.files.clone(), recent, window, cx));
        self.show_panel(view, PanelKind::Files, window, cx);
    }

    /// ⌘R: list the shown file's symbols, or give the list the keys again
    /// if it is shown. They are read when the file is shown; if that hasn't
    /// finished, the list fills in when it does.
    pub(super) fn go_to_symbol(&mut self, _: &GoToSymbol, window: &mut Window, cx: &mut Context<Self>) {
        if !self.showing_file() || self.refocus_panel(PanelKind::Symbols, window, cx) {
            return;
        }
        let list = match self.symbol_language() {
            Err(why) => quick_open::Symbols::Unavailable(why),
            Ok(_) => match &self.pane.symbols {
                Some((g, found)) if *g == self.pane.generation => quick_open::Symbols::Ready(found.clone()),
                _ => {
                    self.read_symbols(window, cx);
                    quick_open::Symbols::Loading
                }
            },
        };
        let cursor_line = self.pane.editor.read(cx).cursor_position().line;
        let view = cx.new(|cx| QuickOpen::symbols(list, cursor_line, window, cx));
        self.show_panel(view, PanelKind::Symbols, window, cx);
    }

    /// ⇧⌘R: search the symbols of every listed file, or give the list the
    /// keys again if it is shown. Lists what was read before while reading
    /// again after a change.
    pub(super) fn go_to_repository_symbol(&mut self, _: &GoToRepositorySymbol, window: &mut Window, cx: &mut Context<Self>) {
        if self.refocus_panel(PanelKind::Repository, window, cx) {
            return;
        }
        self.read_index(window, cx);
        let index = self.index.clone();
        let view = cx.new(|cx| QuickOpen::repository(index, window, cx));
        self.show_panel(view, PanelKind::Repository, window, cx);
    }

    /// ⌘B: go to the definition of the name at the editor's cursor, or list
    /// them if there are several.
    pub(super) fn jump_to_definition(&mut self, _: &JumpToDefinition, window: &mut Window, cx: &mut Context<Self>) {
        // The name is at the editor's cursor, so the editor must have the keys.
        if !self.showing_file() || self.pane.showing_diff() || !self.pane.is_focused(window, cx) {
            return;
        }
        let editor = self.pane.editor.read(cx);
        let Some((lookup, _)) = self.lookup_at(editor.text(), editor.cursor()) else { return };
        self.read_index(window, cx);
        if self.index_reading.is_some() {
            // Show that it's coming; `index_read` finishes the job.
            let view = cx.new(|cx| QuickOpen::definitions(lookup.name.clone(), self.index.clone(), None, window, cx));
            self.show_panel(view, PanelKind::Definitions, window, cx);
            self.definition_wanted = Some(lookup);
        } else {
            let found = self.definitions_of(&lookup);
            self.show_definitions(lookup, found, window, cx);
        }
    }

    /// Go to the one definition found, or list them all (or say there are none).
    fn show_definitions(&mut self, lookup: Lookup, found: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.index.clone() else { return };
        if let [only] = found[..] {
            let hit = index.hit(only);
            return self.open_at(hit.path.to_string().into(), hit.symbol.line, window, cx);
        }
        let view = cx.new(|cx| QuickOpen::definitions(lookup.name, Some(index), Some(found), window, cx));
        self.show_panel(view, PanelKind::Definitions, window, cx);
    }

    /// The name at byte `offset` of `text`, the shown file's, to look up,
    /// with the columns (in characters) it spans.
    fn lookup_at(&self, text: &gpui_kit::base::input::Rope, offset: usize) -> Option<(Lookup, Range<u32>)> {
        let path = self.open.clone()?;
        let line = text.offset_to_position(offset).line;
        let start = text.position_to_offset(&Position::new(line, 0));
        let line_text = text.slice_line(line as usize).to_string();
        let range = index::identifier_at(&line_text, offset.saturating_sub(start))?;
        let from = line_text[..range.start].chars().count() as u32;
        let name = &line_text[range];
        let columns = from..from + name.chars().count() as u32;
        Some((Lookup { name: name.to_string().into(), path, line }, columns))
    }

    /// The symbols named `lookup.name`, those in its file first, leaving out
    /// the definition it was asked from.
    fn definitions_of(&self, lookup: &Lookup) -> Vec<usize> {
        let Some(index) = &self.index else { return Vec::new() };
        let mut found: Vec<usize> = index
            .named(&lookup.name)
            .into_iter()
            .filter(|&i| {
                let hit = index.hit(i);
                !(hit.path == lookup.path.as_ref() && hit.symbol.line == lookup.line)
            })
            .collect();
        found.sort_by_key(|&i| index.hit(i).path != lookup.path.as_ref());
        found
    }

    /// Read the index in the background, unless it is current or being read.
    fn read_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.index_reading.is_some() || (self.index.is_some() && !self.index_stale) {
            return;
        }
        self.index_stale = false;
        let old = self.index.clone();
        let root = self.root.clone();
        let files = self.files.as_ref().clone();
        self.index_reading = Some(cx.spawn_in(window, async move |this, cx| {
            let index = cx
                .background_spawn(async move {
                    let old = old.unwrap_or_default();
                    Arc::new(old.refresh(&root, &files))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| this.index_read(index, window, cx));
        }));
    }

    /// The index has been read: show it in the panel, and finish a ⌘B that
    /// waited for it.
    fn index_read(&mut self, index: Arc<Index>, window: &mut Window, cx: &mut Context<Self>) {
        self.index_reading = None;
        self.index = Some(index.clone());
        let Some(panel) = &self.quick_open else { return };
        match panel.kind {
            PanelKind::Repository => {
                let view = panel.view.clone();
                view.update(cx, |q, cx| q.set_index(index, None, window, cx));
            }
            PanelKind::Definitions => {
                let Some(lookup) = self.definition_wanted.take() else { return };
                let found = self.definitions_of(&lookup);
                if found.len() == 1 {
                    self.close_quick_open(true, window, cx);
                    return self.show_definitions(lookup, found, window, cx);
                }
                let view = panel.view.clone();
                view.update(cx, |q, cx| q.set_index(index, Some(found), window, cx));
            }
            _ => {}
        }
    }

    /// ⌘-click on an underlined name: go to the definitions found for it.
    pub(super) fn follow_hovered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((lookup, found)) = self.hovered.take() else { return };
        self.close_quick_open(false, window, cx);
        self.show_definitions(lookup, found, window, cx);
    }

    /// Show `path` with the cursor on `line` (0-based), in the editor.
    fn open_at(&mut self, path: SharedString, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.close_quick_open(true, window, cx);
        if self.open.as_ref() == Some(&path) && self.showing_file() {
            self.record_jump(window, cx);
            // The symbol is in the editor: swap it back for the diff pane.
            if self.pane.showing_diff() {
                self.pane.toggle(window, cx);
                self.show_file_status(cx);
            }
            place_line(&self.pane.editor, line, window, cx);
            self.focus_code(window, cx);
        } else {
            self.show_request(&path, Some(line + 1), false, window, cx);
        }
    }

    /// The language to read the shown file's symbols as, or why it has none.
    fn symbol_language(&self) -> Result<&'static str, SharedString> {
        let Some(file) = &self.pane.file else { return Err("No file".into()) };
        if file.highlighting_off {
            return Err("No symbols: the file is too large".into());
        }
        file.language
            .map(|lang| symbols::language_for(lang, self.open.as_deref().unwrap_or("")))
            .filter(|lang| symbols::supported(lang))
            .ok_or_else(|| format!("No symbols for {}", file.language_display).into())
    }

    /// Read the shown file's symbols in the background, for the breadcrumb
    /// and ⌘R, unless they are read or being read already. Called whenever
    /// a file is shown or read again.
    pub(super) fn read_symbols(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let generation = self.pane.generation;
        let current = |g: Option<u64>| g == Some(generation);
        if current(self.pane.symbols.as_ref().map(|(g, _)| *g)) || current(self.symbols_reading.as_ref().map(|(g, _)| *g)) {
            return;
        }
        let Ok(lang) = self.symbol_language() else {
            self.symbols_reading = None;
            self.refresh_breadcrumb(cx);
            return;
        };
        let text = self.pane.editor.read(cx).text().to_string();
        let task = cx.spawn_in(window, async move |this, cx| {
            let found = cx.background_spawn(async move { symbols::extract(lang, &text).unwrap_or_default() }).await;
            let found = Rc::new(found);
            let _ = this.update_in(cx, |this, window, cx| {
                this.symbols_reading = None;
                // Another file, or this one read again, replaced it meanwhile.
                if this.pane.generation != generation {
                    return;
                }
                this.pane.symbols = Some((generation, found.clone()));
                if let Some(panel) = this.quick_open.as_ref().filter(|p| p.kind == PanelKind::Symbols) {
                    panel.view.update(cx, |q, cx| q.set_symbols(quick_open::Symbols::Ready(found), window, cx));
                }
                this.refresh_breadcrumb(cx);
            });
        });
        // Replacing an older read drops (cancels) it.
        self.symbols_reading = Some((generation, task));
    }

    /// Point the breadcrumb at the symbol the editor's cursor is in. Cheap
    /// unless the cursor changed lines.
    pub(super) fn refresh_breadcrumb(&mut self, cx: &mut Context<Self>) {
        let line = self.pane.editor.read(cx).cursor_position().line;
        let key = (self.pane.generation, line);
        if self.breadcrumb_at == Some(key) {
            return;
        }
        let crumb: SharedString = match &self.pane.symbols {
            Some((g, found)) if *g == self.pane.generation && self.showing_file() => {
                self.breadcrumb_at = Some(key);
                symbols::at_line(found, line).map(|s| s.path().into()).unwrap_or_default()
            }
            // Not read yet: try again when they are.
            _ => {
                self.breadcrumb_at = None;
                SharedString::default()
            }
        };
        if crumb != self.breadcrumb {
            self.breadcrumb = crumb;
            cx.notify();
        }
    }

    /// If the panel is shown listing `kind`, give it the keys and return
    /// true. Another kind is closed.
    pub(super) fn refocus_panel(&mut self, kind: PanelKind, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match &self.quick_open {
            Some(panel) if panel.kind == kind => {
                panel.view.focus_handle(cx).focus(window, cx);
                true
            }
            Some(_) => {
                // Keep where the keys were before the first panel.
                let return_focus = self.quick_open.as_ref().and_then(|p| p.return_focus.clone());
                self.close_quick_open(false, window, cx);
                if let Some(focus) = return_focus {
                    focus.focus(window, cx);
                }
                false
            }
            None => false,
        }
    }

    pub(super) fn show_panel(&mut self, view: Entity<QuickOpen>, kind: PanelKind, window: &mut Window, cx: &mut Context<Self>) {
        let return_focus = self.find.as_ref().map_or_else(|| window.focused(cx), |p| p.return_focus.clone());
        self.close_find(false, window, cx);
        let events = cx.subscribe_in(&view, window, |this, _, event: &quick_open::Event, window, cx| match event {
            quick_open::Event::Open(path) => this.go_to_path(path.clone(), None, window, cx),
            quick_open::Event::GoTo(line) => {
                this.close_quick_open(false, window, cx);
                this.record_jump(window, cx);
                // The symbol is in the editor: swap it back for the diff pane.
                if this.pane.showing_diff() {
                    this.pane.toggle(window, cx);
                    this.show_file_status(cx);
                }
                place_line(&this.pane.editor, *line, window, cx);
                this.focus_code(window, cx);
            }
            quick_open::Event::OpenAt(path, line) => this.open_at(path.clone(), *line, window, cx),
            quick_open::Event::Run(script) => {
                this.close_quick_open(true, window, cx);
                this.run(script.clone(), cx);
            }
            quick_open::Event::Dismiss => this.close_quick_open(true, window, cx),
        });
        // A click elsewhere, or a key that moves the keyboard (⌘1, F7), closes it.
        let focus = cx.focus_handle();
        let focus_out = cx.on_focus_out(&focus, window, |this, _, window, cx| this.close_quick_open(false, window, cx));
        view.focus_handle(cx).focus(window, cx);
        self.quick_open = Some(QuickOpenPanel { view, kind, focus, return_focus, _subscriptions: [events, focus_out] });
        cx.notify();
    }

    /// Hide quick open, giving the keys back to where they were with `restore`.
    pub(super) fn close_quick_open(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.definition_wanted = None;
        let Some(panel) = self.quick_open.take() else { return };
        if restore {
            match panel.return_focus {
                Some(focus) => focus.focus(window, cx),
                None => self.trees[self.mode].update(cx, |tree, cx| tree.focus(window, cx)),
            }
        }
        cx.notify();
    }
}

impl DirView {
    /// ⇧⌘F: show Find in Files over the All list's files, or give its field
    /// the keys again if it is shown.
    pub(super) fn find_in_files(&mut self, _: &FindInFiles, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = &self.find {
            panel.view.focus_handle(cx).focus(window, cx);
            return;
        }
        // Keep where the keys were before quick open, if it is shown.
        let return_focus = self.quick_open.as_ref().map_or_else(|| window.focused(cx), |p| p.return_focus.clone());
        self.close_quick_open(false, window, cx);
        let view = cx.new(|cx| FindPanel::new(self.root.clone(), &self.files, window, cx));
        let events = cx.subscribe_in(&view, window, |this, _, event: &FindEvent, window, cx| match event {
            FindEvent::OpenAt(path, line) => {
                this.close_find(true, window, cx);
                this.open_at(path.clone(), *line, window, cx);
            }
            FindEvent::Dismiss => this.close_find(true, window, cx),
        });
        // A click elsewhere, or a key that moves the keyboard, closes it.
        let focus = cx.focus_handle();
        let focus_out = cx.on_focus_out(&focus, window, |this, _, window, cx| this.close_find(false, window, cx));
        view.focus_handle(cx).focus(window, cx);
        self.find = Some(FindShown { view, focus, return_focus, _subscriptions: [events, focus_out] });
        cx.notify();
    }

    /// Hide Find in Files, giving the keys back to where they were with `restore`.
    pub(super) fn close_find(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.find.take() else { return };
        if restore {
            match panel.return_focus {
                Some(focus) => focus.focus(window, cx),
                None => self.trees[self.mode].update(cx, |tree, cx| tree.focus(window, cx)),
            }
        }
        cx.notify();
    }
}

/// Finds the definitions of a ⌘-hovered name in the index, by name alone,
/// for the editor's underline and ⌘-click.
pub(super) struct Definitions {
    pub(super) view: WeakEntity<DirView>,
}

impl gpui_kit::base::input::DefinitionProvider for Definitions {
    fn definitions(
        &self,
        text: &gpui_kit::base::input::Rope,
        offset: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<lsp_types::LocationLink>>> {
        // The editor is being updated: read it only through `text`.
        let link = self.view.update(cx, |view, cx| {
            view.read_index(window, cx);
            let (lookup, columns) = view.lookup_at(text, offset)?;
            let found = view.definitions_of(&lookup);
            if found.is_empty() {
                return None;
            }
            // Where the name is, for the underline.
            let line = lookup.line;
            let range = lsp_types::Range::new(Position::new(line, columns.start), Position::new(line, columns.end));
            view.hovered = Some((lookup, found));
            // The editor hands this to `show_document`, which goes to `hovered`.
            Some(lsp_types::LocationLink {
                origin_selection_range: Some(range),
                target_uri: "codey:definition".parse().ok()?,
                target_range: lsp_types::Range::default(),
                target_selection_range: lsp_types::Range::default(),
            })
        });
        Task::ready(Ok(link.ok().flatten().into_iter().collect()))
    }
}
