//! Actions, key bindings and the menu bar.

use super::*;

actions!(
    codey,
    [
        CloseWindow,
        Quit,
        Open,
        Hide,
        Minimize,
        Zoom,
        NextChange,
        PreviousChange,
        NextFile,
        PreviousFile,
        ScrollLineDown,
        ScrollLineUp,
        HalfPageDown,
        HalfPageUp,
        WordForward,
        BigWordForward,
        WordBackward,
        BigWordBackward,
        CursorDown,
        CursorUp,
        ShowAllFiles,
        ShowChangedFiles,
        FocusFile,
        RevealFile,
        TreeDown,
        TreeUp,
        TreeHalfPageDown,
        TreeHalfPageUp,
        TreeOpen,
        TreePreview,
        TreeParent,
        TreeCloseParent,
        TreeFirst,
        TreeLast,
        TreeRefresh,
        ToggleDiff,
        GoToFile,
        GoToSymbol,
        GoToRepositorySymbol,
        FindInFiles,
        JumpToDefinition,
        NavigateBack,
        NavigateForward,
        LastFile,
        LineStart,
        LineEnd,
        ToggleTerminal,
        RunScript,
        SearchWordForward,
        SearchWordBackward,
        SearchNext,
        SearchPrevious,
        SlashFind,
        Find,
        FindEnter,
    ]
);

/// The file tree of directory mode (`gpui_base`'s tree key context).
const TREE_CONTEXT: &str = gpui_kit::base::tree_key_context();

/// The field of an editor's find.
const FIND_FIELD_CONTEXT: &str = "SearchPanel > Input";

/// The code editor itself, not the find box or other inputs inside it.
const EDITOR_CONTEXT: &str = "Input && mode == editor";

pub(super) fn set_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("Codey").items([
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Codey", Hide),
            MenuItem::separator(),
            MenuItem::action("Quit Codey", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("Open…", Open),
            MenuItem::action("Go to File…", GoToFile),
            MenuItem::action("Go to Symbol…", GoToSymbol),
            MenuItem::action("Go to Symbol in Repository…", GoToRepositorySymbol),
            MenuItem::action("Go to Definition", JumpToDefinition),
            MenuItem::action("Find in Files…", FindInFiles),
            MenuItem::action("Back", NavigateBack),
            MenuItem::action("Forward", NavigateForward),
            MenuItem::action("Last File", LastFile),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("View").items([
            MenuItem::action("All Files", ShowAllFiles),
            MenuItem::action("Changed Files", ShowChangedFiles),
            MenuItem::action("Reveal File in List", RevealFile),
            MenuItem::separator(),
            MenuItem::action("Toggle Diff", ToggleDiff),
            MenuItem::action("Toggle Terminal", ToggleTerminal),
            MenuItem::separator(),
            MenuItem::action("Run Script…", RunScript),
        ]),
        // GPUI makes the menu named "Window" the one macOS lists windows in.
        Menu::new("Window").items([MenuItem::action("Minimize", Minimize), MenuItem::action("Zoom", Zoom)]),
    ]);
}

pub(super) fn bind_keys(cx: &mut App) {
    // vi navigation. Bound after `gpui_kit::init`, so these win over the
    // editor's own ctrl-e (end of line) and ctrl-y (redo).
    cx.bind_keys([
        KeyBinding::new("h", MoveLeft, Some(EDITOR_CONTEXT)),
        // Up and down keep a column of their own, so that the cursor can rest
        // on a line's last character (see `BlockCursor`) and still return to
        // its column on a longer line.
        KeyBinding::new("j", CursorDown, Some(EDITOR_CONTEXT)),
        KeyBinding::new("k", CursorUp, Some(EDITOR_CONTEXT)),
        KeyBinding::new("down", CursorDown, Some(EDITOR_CONTEXT)),
        KeyBinding::new("up", CursorUp, Some(EDITOR_CONTEXT)),
        KeyBinding::new("l", MoveRight, Some(EDITOR_CONTEXT)),
        KeyBinding::new("ctrl-e", ScrollLineDown, Some(EDITOR_CONTEXT)),
        KeyBinding::new("ctrl-y", ScrollLineUp, Some(EDITOR_CONTEXT)),
        KeyBinding::new("ctrl-d", HalfPageDown, Some(EDITOR_CONTEXT)),
        KeyBinding::new("ctrl-u", HalfPageUp, Some(EDITOR_CONTEXT)),
        KeyBinding::new("w", WordForward, Some(EDITOR_CONTEXT)),
        KeyBinding::new("shift-w", BigWordForward, Some(EDITOR_CONTEXT)),
        KeyBinding::new("b", WordBackward, Some(EDITOR_CONTEXT)),
        KeyBinding::new("shift-b", BigWordBackward, Some(EDITOR_CONTEXT)),
        KeyBinding::new("0", LineStart, Some(EDITOR_CONTEXT)),
        // Shift+4 on a US keyboard: GPUI matches the character typed.
        KeyBinding::new("$", LineEnd, Some(EDITOR_CONTEXT)),
        // The editor's own find, as ⌘F, but Enter in it then returns to
        // the editor at the match (`FilePane::find_enter`).
        KeyBinding::new("/", SlashFind, Some(EDITOR_CONTEXT)),
        KeyBinding::new("enter", FindEnter, Some(FIND_FIELD_CONTEXT)),
        // Matched by the character typed, like `$`.
        KeyBinding::new("*", SearchWordForward, Some(EDITOR_CONTEXT)),
        KeyBinding::new("#", SearchWordBackward, Some(EDITOR_CONTEXT)),
        KeyBinding::new("n", SearchNext, Some(EDITOR_CONTEXT)),
        KeyBinding::new("shift-n", SearchPrevious, Some(EDITOR_CONTEXT)),
    ]);
    // gpui_kit's Root moves the focus with Tab and Shift+Tab, and the only stops
    // it finds are the tab bars, which then hold the keys. codey moves the keys
    // with its own shortcuts, so both are switched off. Inputs and the terminal
    // bind Tab themselves, deeper in, and still get it.
    cx.bind_keys([KeyBinding::new("tab", NoAction, Some("Root")), KeyBinding::new("shift-tab", NoAction, Some("Root"))]);
    cx.bind_keys([
        KeyBinding::new("f7", NextChange, None),
        KeyBinding::new("shift-f7", PreviousChange, None),
        KeyBinding::new("alt-f7", NextFile, None),
        KeyBinding::new("shift-alt-f7", PreviousFile, None),
        // The tree binds only the arrow keys itself. The rest follow vi and NERDTree.
        // Up and down replace the tree's own, which wrap around at the ends.
        KeyBinding::new("down", TreeDown, Some(TREE_CONTEXT)),
        KeyBinding::new("up", TreeUp, Some(TREE_CONTEXT)),
        KeyBinding::new("j", TreeDown, Some(TREE_CONTEXT)),
        KeyBinding::new("k", TreeUp, Some(TREE_CONTEXT)),
        KeyBinding::new("ctrl-d", TreeHalfPageDown, Some(TREE_CONTEXT)),
        KeyBinding::new("ctrl-u", TreeHalfPageUp, Some(TREE_CONTEXT)),
        KeyBinding::new("h", SelectLeft, Some(TREE_CONTEXT)),
        KeyBinding::new("l", SelectRight, Some(TREE_CONTEXT)),
        KeyBinding::new("enter", TreeOpen, Some(TREE_CONTEXT)),
        KeyBinding::new("o", TreeOpen, Some(TREE_CONTEXT)),
        KeyBinding::new("g o", TreePreview, Some(TREE_CONTEXT)),
        KeyBinding::new("p", TreeParent, Some(TREE_CONTEXT)),
        KeyBinding::new("x", TreeCloseParent, Some(TREE_CONTEXT)),
        KeyBinding::new("g g", TreeFirst, Some(TREE_CONTEXT)),
        KeyBinding::new("shift-g", TreeLast, Some(TREE_CONTEXT)),
        KeyBinding::new("shift-r", TreeRefresh, Some(TREE_CONTEXT)),
        // Only in the tree, so Escape in the editor still closes find.
        KeyBinding::new("escape", FocusFile, Some(TREE_CONTEXT)),
    ]);
    quick_open::bind_keys(cx);
    find_in_files::bind_keys(cx);
    terminal::bind_keys(cx);
    // As in VS Code, on every platform: the terminal tab and back.
    cx.bind_keys([KeyBinding::new("ctrl-`", ToggleTerminal, None)]);
    // Ctrl+Tab on every platform, as in browsers and IDEs.
    cx.bind_keys([KeyBinding::new("ctrl-tab", LastFile, None)]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-0", ShowChangedFiles, None),
        KeyBinding::new("cmd-d", ToggleDiff, None),
        KeyBinding::new("cmd-t", ToggleTerminal, None),
        KeyBinding::new("cmd-g", RunScript, None),
        KeyBinding::new("cmd-o", GoToFile, None),
        KeyBinding::new("cmd-r", GoToSymbol, None),
        KeyBinding::new("cmd-shift-r", GoToRepositorySymbol, None),
        KeyBinding::new("cmd-shift-f", FindInFiles, None),
        // Over the editor's own ⇧⌘F (replace), which a read-only view has no use for.
        KeyBinding::new("cmd-shift-f", FindInFiles, Some("Input")),
        KeyBinding::new("cmd-b", JumpToDefinition, None),
        KeyBinding::new("cmd-[", NavigateBack, None),
        KeyBinding::new("cmd-]", NavigateForward, None),
        // The editor's own ⌘[ / ⌘] (outdent, indent) would win there otherwise.
        KeyBinding::new("cmd-[", NavigateBack, Some(EDITOR_CONTEXT)),
        KeyBinding::new("cmd-]", NavigateForward, Some(EDITOR_CONTEXT)),
        KeyBinding::new("cmd-1", ShowAllFiles, None),
        KeyBinding::new("cmd-j", RevealFile, Some(dir_view::KEY_CONTEXT)),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-shift-o", Open, None),
        KeyBinding::new("cmd-h", Hide, None),
        // The editor's find, through codey so that Enter knows it wasn't `/`.
        KeyBinding::new("cmd-f", Find, Some(EDITOR_CONTEXT)),
        KeyBinding::new("cmd-m", Minimize, None),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-0", ShowChangedFiles, None),
        // Ctrl+D is vi's half page down.
        KeyBinding::new("ctrl-shift-d", ToggleDiff, None),
        // Ctrl+T belongs to the shell (transpose).
        KeyBinding::new("ctrl-shift-t", ToggleTerminal, None),
        KeyBinding::new("ctrl-g", RunScript, None),
        KeyBinding::new("ctrl-o", GoToFile, None),
        KeyBinding::new("ctrl-r", GoToSymbol, None),
        KeyBinding::new("ctrl-shift-r", GoToRepositorySymbol, None),
        KeyBinding::new("ctrl-shift-f", FindInFiles, None),
        KeyBinding::new("ctrl-b", JumpToDefinition, None),
        // Alt+←/→ move by word in the editor.
        KeyBinding::new("ctrl-alt-left", NavigateBack, None),
        KeyBinding::new("ctrl-alt-right", NavigateForward, None),
        KeyBinding::new("ctrl-1", ShowAllFiles, None),
        // Ctrl+J is a newline in the terminal.
        KeyBinding::new("ctrl-shift-j", RevealFile, Some(dir_view::KEY_CONTEXT)),
        KeyBinding::new("ctrl-w", CloseWindow, None),
        KeyBinding::new("ctrl-q", Quit, None),
        KeyBinding::new("ctrl-shift-o", Open, None),
        KeyBinding::new("alt-f4", CloseWindow, None),
        KeyBinding::new("ctrl-f", Find, Some(EDITOR_CONTEXT)),
    ]);
}
