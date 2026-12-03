# codey

A minimal native source viewer: a file tree and syntax-highlighted code, with git change marks and a side-by-side diff. It is read-only and starts fast. Built with Rust and [GPUI](https://github.com/longbridge/gpui-kit).

```
codey src/main.rs
```

![The editor: the changed-files list on the left, and change marks in the gutter and on the scrollbar](docs/editor.png)

⌘D swaps the editor for a side-by-side diff against `HEAD`, with the changed words marked:

![The diff pane: HEAD on the left, the working tree on the right, removed and added lines in red and green](docs/diff.png)

## Install

Requires Rust (stable, via [rustup](https://rustup.rs)). macOS is the supported platform for now.

```
scripts/bundle.sh --install
```

This builds `Codey.app`, copies it to `/Applications` and links `codey` in `~/.cargo/bin` to it. `codey` then hands each folder to the running app and returns at once: one Dock icon, a window per folder, each kept up to date as files change. Folders can also be dropped on the Dock icon, or opened with File › Open… (⌘⇧O).

`cargo install --path .` still works, without the app: each `codey` then runs its own window and returns when it closes.

## Usage

```
codey <FILE>                 # open a file, in the tree of its git repo (or its directory)
codey src/main.rs:40         # open scrolled to line 40
codey +40 src/main.rs        # same; also --line 40
codey --lang rust notes.txt  # override language detection (or --lang plain)
codey .                      # browse a directory: file tree on the left
codey --diff                 # changed files in this git repo vs HEAD, side by side
codey --diff src/            # same, limited to changes under src/
```

Running `codey` again for a folder that's already open brings its window to the front (showing the file, if one is given).

**Keys:** ⌘C copy · ⌘A select all · ⌘F find · ⌘W / ⌘Q close. vi navigation: h j k l · w / W next word · / find · ⌃E / ⌃Y scroll a line · ⌃D / ⌃U half page. In a directory: arrow keys (or h j k l) move and expand / collapse; o / Enter opens a file or toggles a directory (g o opens without leaving the tree; moving the selection opens nothing); p / x go to / close the parent; g g / G first / last row; R refreshes; ⌘1 shows and focuses the list of all files, ⌘0 the list of changed files (per git); Esc focuses the file; ⌘O finds a file by name (IntelliJ-style quick open). In `--diff`: F7 / Shift+F7 next / previous change (continuing into the next / previous file); ⌥F7 / ⇧⌥F7 next / previous file.

**Languages:** Rust, Swift, C, C++, Python, JavaScript, TypeScript/TSX, Go, JSON, TOML, YAML, Markdown, Bash, HTML, CSS, Makefile, CMake, Ruby. The language is detected from the filename, the extension, or a shebang line. Anything else opens as plain text.

**Directories:** in a git repository the tree lists tracked and untracked files and leaves out ignored ones; elsewhere it lists everything except `.git`. At most 20,000 files are listed.

**Limits:** files over 64 MB and binary files are refused. Files over 10 MB or 500K lines open without highlighting.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | Opened (handed to the app, or the window closed normally) |
| 1 | File or directory error (not found, unreadable); with `--diff`, not a git repo or no changes |
| 2 | Usage error |
| 3 | Unsupported content (binary or too large) |

## Development

```
cargo test
cargo run -- src/main.rs   # a binary outside Codey.app runs its own window
```

See [SPEC.md](SPEC.md) for the full behaviour and [AGENTS.md](AGENTS.md) for notes on working in the codebase.
