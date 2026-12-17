# AGENTS.md

codey is a read-only native source viewer built on GPUI. `SPEC.md` is the source of truth for behaviour; update it when behaviour changes.

## Build & test

- Rust comes from rustup (`~/.cargo/bin`). A non-login shell may not have it on PATH: run `. "$HOME/.cargo/env"` first.
- `cargo test`: unit tests for the GPUI-free modules and the CLI parsing in `main.rs`, plus `tests/cli.rs`, which runs the binary for errors reported before a window opens.
- `cargo test --features walkthrough`: also runs `tests/walkthrough.rs`, which drives the real binary and takes screenshots (macOS, needs a logged-in desktop session; about 5 seconds).
- `cargo fmt` before committing; `rustfmt.toml` sets the house style (140 columns, short bodies kept on one line).
- `cargo build --release`. The first build compiles all of GPUI and takes several minutes. Run it in the background.
- `scripts/bundle.sh` builds `target/release/Codey.app`; `--install` puts it in `/Applications` and links `codey` to it (ask before installing). Inside the bundle `codey` hands requests to the running app; a cargo-built binary and `--script` runs open their own window, so tests and `cargo run` never touch the installed app.

## Rules

- Keep codey **fast**. Performance is a feature, not a later cleanup: launch time, scrolling and opening a file should feel instant. Before adding work to launch, file loading or per-frame paths (a git call, a diff, a scan of the text), consider its cost on a large file and in a large repository, bound it (size cutoffs, timeouts, only the visible rows), and measure it with a release build when in doubt. SPEC.md's performance targets are the floor.
- `file.rs`, `language.rs`, `link.rs`, `git.rs`, `diff.rs`, `dir.rs`, `vi.rs`, `fuzzy.rs`, `symbols.rs`, `index.rs`, `find.rs`, `state.rs`, `watch.rs`, `handoff.rs`, `config.rs`, `program_status.rs`, `restart.rs` and `run.rs` must not depend on GPUI.
- Anything that can fail (arguments, file loading, validation) happens in `main.rs` (through `open.rs`) before GPUI starts or the request is handed to the app, so errors reach the terminal with the right exit code (see SPEC.md).
- `gpui-kit` is pinned to `=0.12.0`. Don't bump it casually: GPUI's API changes between releases.

## Working with the GPUI API

- Don't guess API names from memory or older docs. Read the pinned sources:
  - `~/.cargo/registry/src/*/gpui-base-0.12.0/src/input/`: `EditorState` (builder methods, scrolling, cursor)
  - `~/.cargo/registry/src/*/gpui-component-0.12.0/src/`: the `Editor` element, `highlighter/languages.rs` (language ids), theme
  - `~/.cargo/registry/src/*/gpui-pre-0.3.15/src/`: GPUI core (`App`, `Window`, `Context`)
  - `examples/editor/src/main.rs` in `github.com/longbridge/gpui-kit` at tag `v0.12.0`: the reference editor setup
- The editor's docs say it handles "about 50K lines". The large-file cutoff (`HIGHLIGHT_MAX_*` in `language.rs`) exists for that reason. Re-check performance on a 200K-line file after any upgrade.

## Adding a language

1. Check that gpui-component has a `tree-sitter-<lang>` feature and find its id in `highlighter/languages.rs`.
2. Add the feature to `Cargo.toml`.
3. Add one row to `LANGUAGES` in `language.rs`. The `id` must match the highlighter id exactly; it is also the `--lang` value.
4. Update the language table in SPEC.md. The `every_extension_maps_to_its_language` test covers the new extensions automatically.
5. Optional, for Go to Symbol (⌘R): add the grammar crate to Cargo.toml at the version already in `Cargo.lock`, a row to `grammar()` in `symbols.rs` (its `TAGS_QUERY` if it ships one, else a few `@definition.*` patterns), and a test there. The `every_query_compiles` test checks the query.

## Verifying the UI

An agent's terminal usually can't screenshot or script the window (no Screen Recording or Automation permission). Use the walkthrough runner instead: a build with `--features walkthrough` takes `--script <file>`, feeds keystrokes to the window and saves screenshots that GPUI renders itself, so no permission is needed.

```bash
cargo build --features walkthrough
./target/debug/codey src/main.rs:40 --script tests/walkthrough/smoke.txt --script-out /tmp/shots
```

- Commands, one per line: `wait <seconds>`, `key <keystroke>` (GPUI syntax: `cmd-f`, `pagedown`, `shift-down`), `type <text>` (one keystroke per character, into a focused field), `click <x> <y>` (left click, window points from the top left; these equal screenshot pixels), `drag <x1> <y1> <x2> <y2>` (left button down, moved in ten steps, up), `shot <name>`, `write <path> <text>` and `remove <path>` (change the disk, to test the watcher; `\n` is a newline), `quit`. `#` starts a comment.
- Output: `<out>/<name>.png` and `<out>/result.txt` with one `ok` or `failed:` line per command. Exit 0 if all succeeded, 1 if any failed, 2 if the script doesn't parse.
- `tests/walkthrough/vi.txt` and its test show how to assert where the cursor is: find the current-line highlight band in a pixel column right of the text.
- `--script` also works with a directory (`codey . --script ...`) and with `--diff`, so the diff pane can be checked the same way (`key cmd-d` swaps it with the editor, `key f7` steps to the next change).
- Read the PNGs to check the result. The window stays hidden; set `CODEY_WALKTHROUGH_SHOW=1` to show it. The runner draws every frame at a scale of 1 whatever the display's, so screenshots are always 1280x800 at the default size and tests can hard-code pixel positions. On a Retina display a shown window may therefore look shrunk into its top left quarter (not checked).
- Highlighting finishes in the background and there is no signal for it, so start a script with a `wait`.
- A scripted run turns on GPUI's reduced motion, so fades snap and repeat runs give identical PNGs on one machine. Wall-clock state can still differ if a `shot` lands on a boundary, such as the caret blink. Whether PNGs match across machines is untested, so there are no stored reference images.
- The hidden window is never active, so GPUI sends it no focus or blur events: anything drawn from them (the block cursor hiding when the editor loses focus) looks stale in screenshots but works in the app.
- There is no scroll wheel, right click, double click or modifier click yet. Add a command in `src/walkthrough.rs` if you need one.
- `walkthrough` turns on GPUI's `test-support` feature. Never enable it for a release build.

The runner can't show the title bar, the app coming to the front, or how scrolling feels. After UI changes, check what you can with a script, then ask the user to run the remaining items in SPEC.md's manual acceptance list, and don't claim those work until they confirm.
