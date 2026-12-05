# Codebase review

Reviewed on 2026-12-05 at commit `5b13612`. All of `src/` was read. `cargo test` passed (133 passed, 2 ignored) and `cargo clippy --all-targets` gave 16 warnings, 14 of them collapsible `if`s. The walkthrough suite was not run and nothing was measured in a release build, so the performance notes are from reading the code.

The core is in good shape: the GPUI-free modules are small, tested and carefully bounded. The real concerns are blocking work on the main thread, an oversized `viewer.rs`, and a lot of primitive and stringly typing.

## Bugs

- **Ruby doesn't highlight.** `src/language.rs:44` and SPEC.md list Ruby, but `Cargo.toml` has no `tree-sitter-ruby` feature and the grammar isn't in `Cargo.lock`. The status bar will say "Ruby" over plain text. The `every_extension_maps_to_its_language` test can't catch this.
- **Two doc comments are attached to the wrong function.** `src/language.rs:54` (the `too_large_to_highlight` doc sits on `soft_wraps`) and `src/diff.rs:276` (the `gutter_marks` doc sits on `removed_marks`).

## Architectural concerns

### 1. File loads and git run on the main thread

This is the one that conflicts with the "keep codey fast" rule in AGENTS.md.

- `show_file` (`src/viewer.rs:2971`) calls `(self.load)(&id)` synchronously. That is a file read (up to 64 MB), two git subprocesses in `head_text`, and a Myers diff with a 2 s timeout.
- The same applies to `show_request`, `navigate`, `set_mode` (⌘0), `tree_refresh` (`R`, which stats every tracked file) and `step_file`.
- `step_file` (`src/viewer.rs:3060`) is the worst case: it loads changed files in a loop until one has marks.
- The watcher path (`catch_up`) already does all of this with `background_spawn`, so the pattern exists; the interactive paths just don't use it.

### 2. git calls have no timeout and no `GIT_OPTIONAL_LOCKS=0`

`git()` (`src/git.rs:100`) waits on `output()` indefinitely, so a hung LFS filter or network mount hangs whatever called it. Background tools normally set `GIT_OPTIONAL_LOCKS=0` so they never take `index.lock` under the user's own git commands. `git diff HEAD` can probably refresh the index; this was not confirmed against the installed git version.

### 3. `viewer.rs` is 3,700 lines doing about eight jobs

It holds the app lifecycle, the window registry and session saving, keybindings and menus, fonts and theme, the block cursor, the canvas painters, `FilePane`, `DiffPane` and `DirView`. Its module doc still describes an older single-editor design. Natural splits are `app.rs` (run, windows, session), `keys.rs`, `cursor.rs`, `diff_pane.rs` and `dir_view.rs`.

### 4. `open.rs` and `viewer.rs` depend on each other

`ViewerConfig`, `DirConfig`, `Start` and `Relisting` are plain data but live in the GPUI module, so `open.rs` imports `viewer`. `DirConfig` also carries three `Arc<dyn Fn>` closures that all capture the same root. A plain `Send + Sync` struct holding `root` and `lang`, with `load`, `list` and `changed` methods, would do the same job.

### 5. Errors are erased to `String` too early

`LoadError`, `GitError` and `DirError` are good enums, but none implements `std::error::Error`, and `dir_config`, `load_rel` and the loader types all return `Result<_, String>`. The cost shows in `reload_open` (`src/viewer.rs:2930`), which has to call `exists()` to rediscover whether the error meant "file gone".

### 6. The diff is computed twice

`gutter_marks` runs on every load and `align` runs again on ⌘D, both as full line diffs of the same two texts. One diff could produce both.

### 7. Opening a folder runs git with that folder's config

Any `codey://` URL or dropped folder leads to `git diff` and `ls-files` there, which honours repo-local `core.fsmonitor` and filters. This is the same exposure as a shell prompt with git status, but worth a conscious decision since a URL scheme can trigger it.

## Non-idiomatic Rust

- **Integers and strings where enums belong.**
  - `mode: usize` with `ALL_FILES` / `CHANGED_FILES` constants.
  - `side: usize` and `[T; 2]` for old/new.
  - Window `kind: &'static str` (`"dir"` / `"diff"`) keyed into a `BTreeMap<String, Frame>`.
  - `marks: HashMap<String, char>`, with `letter == Some('D')` checked at render, although `ChangeKind` already exists.
- **`Option<Option<&'static str>>` for the language override.** `main.rs` wraps it in a newtype only to appease clap, then unwraps it again. A three-variant enum (detect / plain / named) would read better everywhere.
- **Boolean parameters.** Calls like `this.word(true, false, …)`, `step_file(down, !down, …)` and `close_quick_open(false, …)` are unreadable at the call site. `ViScroll` already shows the fix.
- **Tuples instead of the existing struct.** `(usize, u32, f64)` for line / column / from-top is passed around in half a dozen places while `Place` holds exactly those fields.
- **Cast noise.** Lines flip between `u32` and `usize` constantly, and `f64::from(f32::from(line_height))` appears about fifteen times. Pick one line type and add a `px_f64` helper.
- **Pointer arithmetic for a substring offset.** `lookup_at` (`src/viewer.rs:3251`) subtracts `as_ptr()` values; `identifier_at` should return the range.
- **`if let` pyramids.** `resolve_target` (`src/main.rs:178`) nests five deep. The crate is on edition 2024, so let-chains flatten these; this is the 14 clippy warnings.
- **No rustfmt, lints or CI config.** `cargo fmt --check` reports 517 diffs, so the wide-line style is hand-kept. A `rustfmt.toml` with `max_width` and a `[lints]` table would make it enforceable.
- **Test scaffolding is copied.** There are five pid-keyed temp-dir helpers across `file.rs`, `git.rs`, `dir.rs`, `watch.rs` and `index.rs`. Git tests also silently pass when git is missing (`else { return }`).
- **`std::process::exit(1)` inside `app.run`.** `src/viewer.rs:364` sidesteps the rule that failures happen before GPUI starts.

## Smaller performance notes (unmeasured)

- `existing_files` (`src/dir.rs:120`) stats every file git lists before truncating to 20,000, on every relist.
- `Index::named` is a linear scan over all symbols and runs on each ⌘-hover; a name-to-indices map would fix it.
- `RowPadding::spacers` rebuilds the whole-file layout per call and then filters to the requested range.
- `fuzzy::best` allocates two `Vec<Vec<_>>` per matching candidate, and file search runs on the main thread per keystroke.
- `row_count` (`src/viewer.rs:2344`) probes entries one by one on every `j` / `k`.

## What's good

- The GPUI-free rule holds for the listed core modules, and they carry real tests.
- Diff work is bounded properly (timeout, inline byte cap, time budget, similarity floor).
- The watcher's `Classifier` is a clean pure design, including the "unlisted" learning.
- State writes are atomic, stale async results are dropped by generation counters, and the index uses scoped threads without extra dependencies.
