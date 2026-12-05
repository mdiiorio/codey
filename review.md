# Codebase review

Reviewed on 2026-12-05 at commit `5b13612`. All of `src/` was read. `cargo test` passed (133 passed, 2 ignored) and `cargo clippy --all-targets` gave 16 warnings, 14 of them collapsible `if`s. The walkthrough suite was not run and nothing was measured in a release build, so the performance notes are from reading the code.

Since then concern 1 (file loads and git on the main thread) has been fixed, and the quick fixes have been made: Ruby highlighting, the two misplaced doc comments, `GIT_OPTIONAL_LOCKS=0`, the collapsible `if`s, the pointer arithmetic in `lookup_at`, the `viewer.rs` module doc and a `px_f64` helper. Clippy now gives only the two "very complex type" warnings. Those items are removed below; line numbers are still those of `5b13612`.

The core is in good shape: the GPUI-free modules are small, tested and carefully bounded. The remaining concerns are git calls without a timeout, an oversized `viewer.rs`, and a lot of primitive and stringly typing. The concerns keep their original numbers.

## Architectural concerns

### 2. git calls have no timeout

`git()` (`src/git.rs:100`) waits on `output()` indefinitely, so a hung LFS filter or network mount hangs whatever called it.

### 3. `viewer.rs` is 3,700 lines doing about eight jobs

It holds the app lifecycle, the window registry and session saving, keybindings and menus, fonts and theme, the block cursor, the canvas painters, `FilePane`, `DiffPane` and `DirView`. Natural splits are `app.rs` (run, windows, session), `keys.rs`, `cursor.rs`, `diff_pane.rs` and `dir_view.rs`.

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
- **Cast noise.** Lines flip between `u32` and `usize` constantly. Pick one line type.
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
