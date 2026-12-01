# AGENTS.md

codey is a read-only native source viewer built on GPUI. `SPEC.md` is the source of truth for behaviour; update it when behaviour changes.

## Build & test

- Rust comes from rustup (`~/.cargo/bin`). A non-login shell may not have it on PATH: run `. "$HOME/.cargo/env"` first.
- `cargo test`: unit tests for `file.rs`, `language.rs` and the CLI parsing in `main.rs`.
- `cargo build --release`. The first build compiles all of GPUI and takes several minutes. Run it in the background.

## Rules

- `file.rs` and `language.rs` must not depend on GPUI. A future diff tool will reuse them.
- Anything that can fail (arguments, file loading, validation) happens in `main.rs` before GPUI starts, so errors reach the terminal with the right exit code (see SPEC.md).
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

## Verifying the UI

An agent's terminal usually can't screenshot or script the window (no Screen Recording or Automation permission). After UI changes, check what you can from the terminal (exit codes, stderr, that the process stays up). Then ask the user to run the manual acceptance list in SPEC.md, and don't claim the UI works until they confirm.
