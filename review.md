# Codebase review

Reviewed on 2026-12-05 at commit `5b13612`. All of `src/` was read. `cargo test` passed (133 passed, 2 ignored) and `cargo clippy --all-targets` gave 16 warnings, 14 of them collapsible `if`s. The walkthrough suite was not run and nothing was measured in a release build, so the performance notes are from reading the code.

The core is in good shape: the GPUI-free modules are small, tested and carefully bounded. The review found blocking work on the main thread, an oversized `viewer.rs`, and a lot of primitive and stringly typing.

## Progress

Updated 2026-12-07. Fixed on branch `claude/review-md-tasks-3ab8ca` (not merged or pushed):

| Item | Fix | Commit |
|---|---|---|
| Quick fixes | Ruby highlighting (`tree-sitter-ruby` feature), the two misplaced doc comments, `GIT_OPTIONAL_LOCKS=0`, the 14 collapsible `if`s as let-chains, `identifier_at` returning a range instead of pointer arithmetic in `lookup_at`, the module doc, a `px_f64` helper | `ccd7c66` |
| 1. File loads and git on the main thread | Opening a file (tree, quick open, ⌘B, ⌘[ / ⌘], ⌃⇥, F7 into another file, requests), ⌘0 and R read in the background; a newer request drops an older one | `9f04fac` |
| 2. git calls with no timeout | A git command still running after 10 s is killed and reported as failed | `b5cb31c` |
| 3. `viewer.rs` doing eight jobs | Split into `src/viewer/` (`app`, `keys`, `editor`, `cursor`, `file_pane`, `diff_pane`, `dir_view`, `dir_view/jumps`) and a GPUI-free `src/config.rs` | `1183c37` |
| 4, in part. `open.rs` and `viewer` depending on each other | The config types moved to `config.rs`, so `open.rs` no longer imports `viewer` | `1183c37` |
| 5. Errors erased to `String` | `LoadError`, `GitError` and `DirError` implement `std::error::Error`; the loaders return them; `open.rs` has an `OpenError`; `reload_open` no longer calls `exists()` | `2b06ff5` |
| 6. The diff computed twice | One `LineDiff`, made at load, gives the marks and the diff pane's alignment; ⌘D on a 200K-line file went from 31 ms to 6 ms | `3106783` |

Current state: `cargo test` passes (142 unit tests). `cargo clippy --all-targets` gives only the two "very complex type" warnings (`src/diff.rs`, `src/symbols.rs`), left as they are. The walkthrough suite passed at 1x; with only a Retina display connected the window renders at 2x and 8 of its 19 tests fail on pixel positions, the same on commits before these changes, so that is the harness, not the app. Making it scale-aware is a separate task.

Still open, below: concern 4's closures, concern 7 (a decision), the non-idiomatic Rust items, tooling, and the smaller performance notes. Concerns keep their original numbers. Locations below are in the current tree.

## Architectural concerns

### 4. `DirConfig` carries three closures

`ViewerConfig`, `DirConfig`, `Start` and `Relisting` now live in the GPUI-free `config.rs`, so `open.rs` no longer imports `viewer`. `DirConfig` still carries three `Arc<dyn Fn>` closures that all capture the same root. A plain `Send + Sync` struct holding `root` and `lang`, with `load`, `list` and `changed` methods, would do the same job.

### 7. Opening a folder runs git with that folder's config

Any `codey://` URL or dropped folder leads to `git diff` and `ls-files` there, which honours repo-local `core.fsmonitor` and filters. This is the same exposure as a shell prompt with git status, but worth a conscious decision since a URL scheme can trigger it. The 10 s timeout now bounds a hang, not what such a hook does.

## Non-idiomatic Rust

- **Integers and strings where enums belong.**
  - `mode: usize` with `ALL_FILES` / `CHANGED_FILES` constants (`src/viewer/dir_view.rs`).
  - `side: usize` and `[T; 2]` for old/new (`src/viewer/diff_pane.rs`).
  - Window `kind: &'static str` (`"dir"` / `"diff"`) keyed into a `BTreeMap<String, Frame>` (`src/viewer/app.rs`).
  - `marks: HashMap<String, char>`, with `letter == Some('D')` checked at render (`src/viewer/dir_view.rs`), although `ChangeKind` already exists.
- **`Option<Option<&'static str>>` for the language override.** `main.rs` wraps it in a newtype only to appease clap, then unwraps it again. A three-variant enum (detect / plain / named) would read better everywhere.
- **Boolean parameters.** Calls like `this.word(true, false, …)`, `step_file(down, !down, …)` and `close_quick_open(true, …)` are unreadable at the call site. `ViScroll` already shows the fix.
- **Tuples instead of the existing struct.** `(usize, u32, f64)` for line / column / from-top is passed around in half a dozen places while `Place` holds exactly those fields.
- **Cast noise.** Lines flip between `u32` and `usize` constantly. Pick one line type.
- **No rustfmt, lints or CI config.** `cargo fmt --check` reports 544 diffs, so the wide-line style is hand-kept. A `rustfmt.toml` with `max_width` and a `[lints]` table would make it enforceable.
- **Test scaffolding is copied.** There are pid-keyed temp-dir helpers in `file.rs`, `git.rs`, `dir.rs`, `watch.rs` and `index.rs`, and inline ones in `open.rs`'s tests. Git tests also silently pass when git is missing (`else { return }`).
- **`std::process::exit(1)` inside `app.run`.** `src/viewer/app.rs:231` sidesteps the rule that failures happen before GPUI starts. A decision: keep it, or move the failure before GPUI starts.

## Smaller performance notes (unmeasured)

- `existing_files` (`src/dir.rs:126`) stats every file git lists before truncating to 20,000, on every relist.
- `Index::named` is a linear scan over all symbols and runs on each ⌘-hover; a name-to-indices map would fix it.
- `RowPadding::spacers` (`src/viewer/diff_pane.rs`) rebuilds the whole-file layout per call and then filters to the requested range.
- `fuzzy::best` allocates two `Vec<Vec<_>>` per matching candidate, and file search runs on the main thread per keystroke.
- `row_count` (`src/viewer/dir_view.rs:45`) probes entries one by one on every `j` / `k`.

## What's good

- The GPUI-free rule holds for the listed core modules, and they carry real tests.
- Diff work is bounded properly (timeout, inline byte cap, time budget, similarity floor), and now runs once per load, off the main thread.
- The watcher's `Classifier` is a clean pure design, including the "unlisted" learning.
- State writes are atomic, stale async results are dropped by generation counters, and the index uses scoped threads without extra dependencies.
