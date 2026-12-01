# codey

A minimal native viewer that opens one source file in a window with syntax highlighting. It is read-only and starts fast. Built with Rust and [GPUI](https://github.com/longbridge/gpui-kit).

```
codey src/main.rs
```

## Install

Requires Rust (stable, via [rustup](https://rustup.rs)). macOS is the supported platform for now.

```
cargo install --path .
```

## Usage

```
codey <FILE>                 # open a file
codey src/main.rs:40         # open scrolled to line 40
codey +40 src/main.rs        # same; also --line 40
codey --lang rust notes.txt  # override language detection (or --lang plain)
cat foo.py | codey -         # read from stdin
codey --diff                 # changed files in this git repo vs HEAD, side by side
codey --diff src/            # same, limited to changes under src/
```

`codey` blocks until the window is closed, so it works as a `git difftool`- or `$EDITOR`-style command.

**Keys:** ⌘C copy · ⌘A select all · ⌘F find · ⌘W / ⌘Q close. vi navigation: h j k l · w / W next word · / find · ⌃E / ⌃Y scroll a line · ⌃D / ⌃U half page. In `--diff`: F7 / Shift+F7 next / previous change (continuing into the next / previous file); ⌥F7 / ⇧⌥F7 next / previous file.

**Languages:** Rust, Swift, C, C++, Python, JavaScript, TypeScript/TSX, Go, JSON, TOML, YAML, Markdown, Bash, HTML, CSS, Makefile, CMake, Ruby. The language is detected from the filename, the extension, or a shebang line. Anything else opens as plain text.

**Limits:** files over 64 MB and binary files are refused. Files over 10 MB or 500K lines open without highlighting.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | Window opened and closed normally |
| 1 | File error (not found, directory, unreadable); with `--diff`, not a git repo or no changes |
| 2 | Usage error |
| 3 | Unsupported content (binary or too large) |

## Development

```
cargo test
cargo run -- src/main.rs
```

See [SPEC.md](SPEC.md) for the full behaviour and [AGENTS.md](AGENTS.md) for notes on working in the codebase.
