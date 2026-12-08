# codey — Spec

A minimal native desktop viewer that browses a directory with a file tree and shows source files with syntax highlighting. Opening a file opens the tree of its repository with that file shown.

```
codey <file>
codey <dir>
codey --diff [path]
```

## Goals

- Open one file, read-only, with accurate syntax highlighting and line numbers.
- Launch fast and stay smooth on large files (target: 200K lines).
- Native-quality text rendering (GPUI uses CoreText on macOS, DirectWrite on Windows).
- Fail clearly in the terminal when the file can't be shown.

## Non-goals (v1)

- Editing or saving
- File tabs, or more than one file shown at once (outside the diff pane). The only tabs over the file are Code and Terminal (see Directory mode).
- LSP, diagnostics, type-aware go to definition (symbols come from each file's syntax, and go to definition matches names only: it can't tell which `Tick` a call means, so it lists them)
- Diff features beyond the diff pane and the gutter's change marks below (see Future)
- Settings UI

## Stack

| Concern | Choice |
|---|---|
| Language | Rust (stable, edition 2024) |
| UI | GPUI via `gpui-kit` **=0.12.0** (re-exports `gpui`, `gpui-base`, `gpui-component`, and pins a matching GPUI version) |
| Highlighting | Tree-sitter through gpui-component's code editor (`tree-sitter` + per-language `tree-sitter-<lang>` features) |
| CLI parsing | `clap` (derive) |
| Errors | `anyhow` |

> **API reference:** the editor setup follows `examples/editor` in `longbridge/gpui-kit` at tag `v0.12.0`. The editor state type (`EditorState`) lives in `gpui-base`, and the `Editor` element in `gpui-component`. The API changes between releases, so when upgrading, take names from the new version's sources, not from this spec.

## CLI

```
codey [OPTIONS] <FILE>         # the file's repository (or directory), with the file open
codey [OPTIONS] <DIR>          # browse a directory (see Directory mode)
codey --diff [OPTIONS] [PATH]  # open with the diff against HEAD shown (see Diff pane)
codey --help
codey --version
```

| Option | Meaning |
|---|---|
| `--lang <LANG>` | Override language detection. `LANG` is a name from the language table (e.g. `rust`, `python`) or `plain`. An unknown name is a usage error (exit 2) that lists the valid names. |
| `--line <N>`, `+N` | Scroll to line `N` (1-based) and put it near the top of the view. Clamp to the last line if `N` is past the end. With a directory it is a usage error (exit 2). |
| `--diff` | Open with the diff pane shown (see Diff pane). `FILE` becomes optional and defaults to `.`. Can't be combined with `--line` (exit 2). |

- `FILE` is required, except with `--diff`. Relative paths resolve against the current working directory.
- **A file opens in directory mode** (see Directory mode), not in a window of its own: the directory listed is the root of the git repository holding the file or, outside a repository (or if git isn't installed), the file's own directory. The file is open, selected in the All list (its parent directories expanded), scrolled to its `--line` if one was given, and has the keyboard. A file the list doesn't hold (an ignored file, or one past the 20,000-file limit) still opens; the tree then keeps its first row selected. There is no stdin input: `-` is a path like any other.
- **`path:N` shorthand:** if `FILE` doesn't exist as given, but ends in `:N` (N all digits) and the part before the colon does exist, treat it as `--line N` on that path. This makes `grep -n` output pasteable while keeping filenames that contain colons, and Windows drive letters, working. If both `--line` and `:N` are given, `--line` wins.
- Every validation error is printed to stderr **before** any window opens, and the process exits non-zero.
- **Inside `Codey.app`** (see The app), `codey` checks its arguments as above, hands the request to the app, and returns at once with exit `0`. It doesn't wait for the window.
- **Outside a bundle** (a binary built by cargo, e.g. `cargo run`), and for scripted runs, the process opens its own window, blocks until it closes, then exits `0`. It quits when the window closes (GPUI doesn't on macOS by default) and calls `cx.activate(true)` at launch so the window comes to the front.

## The app

Installed as `Codey.app`, codey is one process with one Dock icon and any number of windows, each watching its folder, running until its last window closes.

- **Bundle:** `scripts/bundle.sh` builds `target/release/Codey.app` (`Info.plist` from `macos/Info.plist`, the icon built from `macos/icon.png` with `sips` and `iconutil`, ad hoc signed); `--install` copies it to `/Applications`, registers it with Launch Services, and links `codey` in `~/.cargo/bin` to the binary inside it. The bundle registers the `codey` URL scheme and offers itself (never as the default) for folders and text files.
- **Which role:** the binary checks whether it runs from inside a `.app` bundle (following symlinks). Started by macOS (no arguments, stdin not a terminal; an old-style `-psn_` argument is ignored), it runs as the app. With arguments it is the command line. `codey` typed with no arguments is still a usage error.
- **Handoff:** after checking, the command line runs `open -a <its bundle> "codey://open?dir=…&file=…&line=…&diff=1&lang=…"`. The values are percent-encoded; `dir` is the canonical directory to list, `file` the path in it (already resolved: a file's repository root, `--diff`'s first changed file). macOS starts the app if needed or passes the URL to the running one, so there is never a second process. If `open` fails, `codey: <message>`, exit 1.
- **Opening a request:** if a window already shows that directory, it comes to the front, showing the file (if one was asked for) at its line, as a diff with `--diff`. Otherwise listing and loading run off the main thread and a new window opens, its kind's saved frame moved 22 points down and right for each window already open (up to 8). A file that can no longer be shown still opens its folder, with the reason in place of the editor. Other errors (the folder gone since the check) go to stderr.
- **Crashes:** the app has no terminal, and a panic inside an AppKit callback (a key press) aborts with a crash report that leaves out the panic's message. So the app also appends each panic's message, thread and backtrace to `~/Library/Logs/Codey/panic.log`. The command line and cargo-built windows keep stderr only.
- **Finder and the Dock:** a folder or file dropped on the Dock icon, or opened with Open With, opens as `codey PATH` would. Started without a request (from Finder or Spotlight) and with no windows to bring back (see Remembered between runs), the app shows the Open panel (folders and files, several at once); cancelling it quits the app.
- **Windows come back:** at launch, however it was started, the app first opens the windows that were open when it last quit, each at its own frame, with its file at the cursor's line and the diff pane on if it was. A request that came with the launch is handled after them, so a folder already brought back comes to the front instead of opening twice. A folder that is gone is skipped (on stderr); a file that is gone opens its folder with the reason, as a request would. A binary built by cargo and scripted runs neither keep nor bring back windows.
- **Windows:** ⌘W closes one; closing the last one quits the app, as does ⌘Q. A request that fails with no window open also quits it, so the app never lingers in the Dock without a window. Menus: Codey (Services, Hide ⌘H, Quit ⌘Q), File (Open… ⌘⇧O, Go to File… ⌘O, Go to Symbol… ⌘R, Go to Symbol in Repository… ⇧⌘R, Go to Definition ⌘B, Back ⌘[, Forward ⌘], Last File ⌃⇥, Close Window ⌘W), View (All Files ⌘1, Changed Files ⌘0, Toggle Diff ⌘D), Window (Minimize ⌘M, Zoom, and the open windows, listed by macOS).

### Exit codes

| Code | Meaning |
|---|---|
| 0 | Window opened and closed normally; inside `Codey.app`, the request was handed to the app |
| 1 | File or directory error (not found, permission denied, unreadable). With `--diff`: not a git repository (or an ignored file), git not found or failed, or no changes |
| 2 | Usage error (from clap, including an unknown `--lang`) |
| 3 | Unsupported content (binary file, or too large). With `--diff`: every changed file is binary or too large |

## File loading

Done in `main` before GPUI starts, for the file given on the command line; files opened from the tree go through the same steps (see Directory mode).

1. Keep the path exactly as the user typed it for error messages. Then resolve it against the working directory (applying the `path:N` rule above).
2. If it is a directory, open Directory mode instead. Reject it if it doesn't exist or can't be read. Show the path as typed: `codey: src/foo.rs: No such file or directory`.
3. Reject files larger than **64 MB** (exit 3).
4. Canonicalize the path.
5. Read the bytes. Treat the content as **binary** if the first 8 KB contain a NUL byte, and reject it (exit 3): `codey: image.png: binary file not shown`.
6. Strip a UTF-8 BOM if present.
7. Decode as UTF-8. If decoding fails, decode lossily and show `UTF-8 (lossy)` in the status bar.
8. Normalize CRLF to LF for display. Don't change the file on disk.

## Language detection

In order:

1. **`--lang`**, if given.
2. **Exact filename**: `Makefile`, `makefile`, `GNUmakefile`, `CMakeLists.txt`, `.bashrc`, `.zshrc`, `Cargo.lock` (as TOML). (No `Dockerfile`: there is no Dockerfile grammar in gpui-kit 0.12.0.) This comes before the extension check so that adding an extension mapping later (e.g. `txt`) can't shadow these.
3. **File extension** → language (table below). Match case-insensitively.
4. **Shebang** on the first line, for `python`, `bash`, `sh`, `zsh`, `node`, `ruby`:
   - Take the interpreter from `#!/path/to/interp` or `#!/usr/bin/env [-S] interp`, skipping env flags and `VAR=value` assignments.
   - Use the basename and strip a trailing version (`python3`, `python3.12` → `python`).
5. Otherwise **plain text** (no highlighting, still fully functional).

v1 languages. The `--lang` name is the gpui-component highlighter id.

| Language | `--lang` | Extensions | Filenames / shebang | Symbols (⌘R) |
|---|---|---|---|---|
| Rust | `rust` | `rs` | | tags query + `impl`, trait methods, `const`, `static` |
| Swift | `swift` | `swift` | | tags query + extensions |
| C | `c` | `c`, `h` | | tags query + fields; `.h` files are read as C++ |
| C++ | `cpp` | `cc`, `cpp`, `cxx`, `hpp`, `hh`, `hxx` | | tags query + fields, namespaces |
| Python | `python` | `py` | `python` | tags query |
| JavaScript | `javascript` | `js`, `mjs`, `cjs`, `jsx` | `node` | tags query |
| TypeScript | `typescript` | `ts` | | JavaScript's + TypeScript's tags queries + enums, type aliases |
| TSX | `tsx` | `tsx` | | as TypeScript |
| Go | `go` | `go` | | tags query |
| JSON | `json` | `json` | | |
| TOML | `toml` | `toml` | `Cargo.lock` | |
| YAML | `yaml` | `yaml`, `yml` | | |
| Markdown | `markdown` | `md`, `markdown` | | headings |
| Bash | `bash` | `sh`, `bash`, `zsh` | `.bashrc`, `.zshrc`; `bash`, `sh`, `zsh` | functions |
| HTML | `html` | `html`, `htm` | | |
| CSS | `css` | `css` | | |
| Makefile | `make` | `mk` | `Makefile`, `makefile`, `GNUmakefile` | |
| CMake | `cmake` | `cmake` | `CMakeLists.txt` | |
| Ruby | `ruby` | `rb` | `ruby` | |
| (none) | `plain` | | | |

Make, CMake and Ruby were added beyond the original list so that the listed filenames and the `ruby` shebang actually highlight.

Keep the mapping, including the `--lang` names, in the one `LANGUAGES` table in `language.rs`. Adding a language is a one-line change there plus the matching `tree-sitter-<lang>` feature in Cargo.toml.

### Large-file cutoff

Above **10 MB or 500K lines**, show the file as plain text even if a language was detected. This keeps launch time and memory within the targets. Note it in the status bar (`highlighting off (large file)`). Keep both thresholds as constants in `language.rs` or `file.rs`.

## Window & UI

- **Title:** the directory's title (see Directory mode), whatever file is shown; the file's name is on the Code tab.
- **Initial size:** 1280×800 logical px, centered (1400×800 with `--diff`), unless an earlier run saved one (see Remembered between runs). Minimum 400×300.
- **Content:** the file tree (see Directory mode) and a read-only code editor:
  - Line numbers in a gutter
  - Change marks in the gutter, between the line numbers and the text, for a file in a git repository: how the file on disk differs from `HEAD` (staged and unstaged together, like `git diff HEAD`). A green bar beside added lines, a blue bar beside modified ones (a change with lines on both sides), and a short red mark on the boundary where lines were removed. The same colours mark the changes on the scrollbar track, in its left third. The comparison is line based, as in the diff pane, and taken when the file is loaded. A file `HEAD` doesn't have (new, untracked or no commits yet) is all added. There are no marks, and no strip for them, outside a repository, for an ignored file, if git is missing or fails, or if the `HEAD` version is binary or over 64 MB. Rename detection doesn't apply, so a renamed file is all added. In directory mode the strip stays once a file with marks has been shown, so the text doesn't shift between files. The diff pane doesn't show them; its bands already mark the changes. F7 moves the cursor to the first line of the next change below the cursor's line and Shift+F7 to the previous one above it (from inside a change, its own first line), placed near the top like a `--line` target; a removal is reached on the line below it, or the last line at the end of the file. Past the last change F7 opens the next file of the Changed list (in the order it lists them) at its first change, and before the first change Shift+F7 opens the previous file at its last change, selecting it in the shown tree; the list is read from git again for this, and files that can't be shown or have no marks are passed over. With no file open, F7 starts at the first changed file and Shift+F7 at the last. At the last change of the last file (or the first of the first) the key does nothing, as it does past the ends of a file outside git. It also gives the file the keys, even from the tree. While the diff pane is shown, F7 / Shift+F7 step through its changes instead (see Diff pane), and on into other files the same way.
  - Monospace font, 13 px: JetBrains Mono NL (JetBrains Mono without ligatures) if installed, otherwise the theme's monospace font (Menlo on macOS). Checked once at launch by resolving that one family (a few ms; listing all fonts takes about 50 ms). Only the code editors use it.
  - UI font (tree, tabs, find box, headers, status bar): Inter if installed, checked the same way; otherwise the theme's UI font (the system font).
  - Block cursor: the character under the cursor is drawn inverted (caret colour behind it, background colour as its ink). The editor only draws a thin caret, which sits at the block's left edge in the same colour. As in vi's normal mode, the cursor rests on a character, never past the end of a line: whatever puts it after a line's last character (End, →, a click past the text, ⌘↓) leaves it on that character instead, and the empty line after a final newline can't be reached. On an empty line it sits on the newline, whose cell is filled in the caret colour. On a tab, which spans several cells, the block is one cell wide at the tab's last column, as in vi, and the thin caret is hidden. A selection (shift+arrows, the mouse) can still end after a line. The block shows in every editor, including both sides of the diff pane. The block shows only while that editor has focus (in the diff pane, only on the focused side). It doesn't blink.
  - Markdown is soft wrapped at the editor's width, re-wrapping as the window resizes; a wrapped line keeps one line number, and every row of it but the last ends in a muted `↩` at the right edge of the text. Other languages and plain text don't wrap and scroll horizontally instead. A Markdown file over the highlighting cutoff counts as plain text, so it doesn't wrap either. j/k and ↑/↓ move by line, not by wrapped row, as in vi.
  - Scrollbars stay visible whenever the content can scroll (they don't fade out), whatever the macOS "Show scroll bars" setting says
  - Tab width 4
  - The current-line highlight may stay off, since there's no cursor-driven workflow
- **Theme:** follows the OS light/dark setting at launch, using gpui-component's built-in light/dark themes. In light mode the code editors and their gutters have a warm off-white background, `#F6F6EF`; the tree, headers and status bar keep the theme's colours.
- **Status bar:** language name · line count · encoding (`UTF-8` or `UTF-8 (lossy)`) · large-file note when highlighting is off. On the right, the breadcrumb (see Go to Symbol), then, at the right end behind a thin rule, what the repository has checked out (see Branch).

### Interaction

| Action | macOS | Windows/Linux |
|---|---|---|
| Select text | mouse / shift+arrows | same |
| Copy | ⌘C | Ctrl+C |
| Select all | ⌘A | Ctrl+A |
| Find (if the editor supports it) | ⌘F | Ctrl+F |
| Close window / quit | ⌘W, ⌘Q | Ctrl+W, Ctrl+Q (and Alt+F4 on Windows) |
| Move in the tree (directory mode) | ↑ / ↓ or k / j; → / ← or l / h expand / collapse | same |
| Open (tree) | o or Enter: toggle a directory; open a file and go to it. g o: open a file, stay in the tree | same |
| Parent directory (tree) | p selects it; x selects and collapses it | same |
| First / last row (tree) | g g / G | same |
| Refresh the shown list (tree) | R | same |
| Show and focus the all-files list (directory mode) | ⌘1 | Ctrl+1 |
| Show and focus the changed-files list (directory mode) | ⌘0 | Ctrl+0 |
| Focus the file, from the tree (directory mode) | Esc | same |
| Next / previous change | F7 / Shift+F7 | same |
| Swap the editor and the diff pane | ⌘D | Ctrl+Shift+D |
| Next / previous changed file (directory mode) | ⌥F7 / ⇧⌥F7 | Alt+F7 / Shift+Alt+F7 |
| Quick open: find a file by name | ⌘O | Ctrl+O |
| Go to Symbol: find a definition in the shown file | ⌘R | Ctrl+R |
| Go to Symbol in Repository: find a definition in any listed file | ⇧⌘R | Ctrl+Shift+R |
| Go to the definition of the name at the cursor | ⌘B, or ⌘-click | Ctrl+B, or Ctrl-click |
| Back / forward to where a jump left from | ⌘[ / ⌘] | Ctrl+Alt+← / Ctrl+Alt+→ |
| The file shown before this one | Ctrl+Tab | Ctrl+Tab |
| Choose a script to run in the background (directory mode) | ⌘G | Ctrl+G |
| Scroll | trackpad / wheel / PgUp / PgDn / Home / End | same |
| vi: cursor left / down / up / right | h / j / k / l | same |
| vi: next word / next blank-separated word | w / W | same |
| vi: back a word / blank-separated word | b / B | same |
| vi: start / end of line | 0 / $ | same |
| vi: find (same as ⌘F) | / | same |
| vi: scroll one line down / up (cursor stays on screen) | ⌃E / ⌃Y | Ctrl+E / Ctrl+Y |
| vi: half page down / up (cursor moves with it) | ⌃D / ⌃U | Ctrl+D / Ctrl+U |

Typing, paste, cut, and undo do nothing.

**vi keys.** h/j/k/l move the cursor like the arrow keys, and the view follows the cursor. j/k and ↓/↑ go to the same column on the next or previous line, or to the line's last character if it is shorter, and a run of them returns to the starting column on a longer line, as in vi. Columns count characters (a tab is one). They stop at the first and last lines. w moves to the start of the next word: a run of letters, digits and `_`, or a run of other non-blank characters (so `()` is one word). W moves to the start of the next run of non-blank characters. Both cross lines, stop at empty lines, and with no next word go to the last character. b and B move back the same way, to the start of the word the cursor is in or, at a word's start already, of the word before; they too cross lines and stop at empty lines (not at lines of only blanks), and with no word before go to the start of the text. 0 moves to the line's first character and $ to its last (on an empty line both stay put), scrolling sideways to show it; after $, j/k go to the last character of each line they reach, as in vi, until another key moves the cursor. $ is matched by the character typed, so it is Shift+4 on a US keyboard and wherever `$` is elsewhere. / opens the editor's find, like ⌘F. ⌃E/⌃Y scroll by one line and leave the cursor where it is, unless it would go off screen; then, as in vi, it moves (keeping its column) to the first or last visible line. A line cut off at the edge counts as visible, and the editor scrolls it fully into view. ⌃D/⌃U scroll by half the visible height and move the cursor down/up by the same number of lines, keeping its column where the line is long enough. The keys are bound only in the code editor's key context (`Input && mode == editor`), so typing in the find box is unaffected; they take precedence over the editor's own ⌃E (end of line) and ⌃Y (redo). There are no counts (`5j`), modes or other vi commands (no e, n, ^). In the diff pane they act on the focused side, and the other side follows through the scroll sync; ⌃D/⌃U move the cursor by lines while padding rows count toward the scroll, so the cursor can drift slightly relative to the view.

## Directory mode

`codey <DIR>` (for example `codey .`) opens a window with a file tree on the left and the selected file on the right. `codey <FILE>` opens the same window for the file's repository (see CLI).

- **Which files:** inside a git repository the list comes from git: tracked files plus untracked ones that aren't ignored, limited to `DIR`. Files deleted from the working tree and submodules are left out. Outside a repository (or if git isn't installed) the directory is walked; `.git` is skipped, symlinks to directories are not followed, and unreadable subdirectories are skipped. Either way, a directory with no files in it is not shown.
- **Running git:** git runs with `/opt/homebrew/bin` and `/usr/local/bin` added to the end of `PATH` when missing. An app started from the Dock or Finder gets only macOS's default `PATH`, and git needs to find tools such as `git-lfs`, which it runs as a filter in an LFS repository whenever an LFS file's timestamp no longer matches the index. It runs with `GIT_OPTIONAL_LOCKS=0`, so codey never takes `index.lock` under the user's own git commands. A git command still running after 10 seconds (a hung filter, a dead network mount) is killed and counts as failed, with the message `git <command> took longer than 10 s`: the marks and the Changed list behave as when git fails.
- **Limit:** at most 20,000 files are listed. Past that the status bar says `first 20000 files shown`.
- **Order:** directories first, then files, each sorted by name ignoring case. Directories start collapsed.
- **Change letters:** in a git repository, each changed file carries the same letter on the right as in the Changed list (below). They are read from git in the background after the window opens, so they can appear a moment after the tree, and follow changes on disk (see Watching for changes). Collapsed directories show no letter. Outside a repository there are none.
- **Loading:** the listing runs in `main` before GPUI starts (for `codey <FILE>`, after the file has loaded, so the file's errors come first). A directory that can't be read prints `codey: <path>: <message>` and exits 1. The list is taken at launch and again on R.
- **Opening a file:** moving the selection never opens a file. `o` or Enter on a file opens it and gives the file the keyboard; `g o` opens it and leaves the keyboard in the tree; clicking a file opens it. The file is read with the same validation and decoding as one given on the command line. Reading it (with git for its marks and the diff against `HEAD`) runs off the main thread, as does every other file the window opens (quick open, ⌘B, ⌘[ / ⌘], ⌃⇥, F7 into another file, a request): the shown file stays on screen until the new one is read, keys typed meanwhile go where they went before, and if another file is asked for meanwhile, only the last one is shown. One that can't be shown (binary, over 64 MB, unreadable) can't use exit codes, so its message replaces the editor: `image.png: binary file not shown`. Clicking a directory expands or collapses it.
- **Two lists:** a tab bar above the tree switches between **All** (the list above) and **Changed**. The two tabs share the panel's width equally and the shown one is underlined. ⌘1 shows All and ⌘0 shows Changed (Ctrl+1 / Ctrl+0 elsewhere); clicking a tab does the same. Neither key toggles: pressed while its list is already up, it gives the tree the keyboard, and ⌘0 also refreshes the changed list. All is shown first. Showing a list gives the tree the keyboard and keeps the open file; if the new list contains it, it is selected there (expanding its parent directories), otherwise the first row is selected.
- **Changed** lists the files under `DIR` that differ from `HEAD`, staged and unstaged together, plus untracked files that aren't ignored, and deleted files. Each file has a letter on the right: `M` modified, `A` added, `R` renamed, `D` deleted, `U` untracked. A deleted file's name is dimmed and struck through. Every directory starts expanded. The list is read from git each time it is shown, off the main thread (the list shown until then is the one the watcher keeps), and again as files change (see Watching for changes). With nothing to list it says `No changes`; outside a repository, `Not a git repository`; if git fails, git's message. Opening a file shows the working-tree file with its change marks in the gutter, or its diff while the diff pane is on. A deleted file shows its `HEAD` version (highlighted, decoded like a file on disk, unless it is binary or over 64 MB) with one red bar beside all of its lines (a short red mark for an empty file), and ` · deleted` in the status bar. In the diff pane its `HEAD` side is all removed and the other side, headed `Working tree (deleted)`, is empty; ⌘D on a deleted file opens the diff at its top. F7 and Alt+F7 treat it like any other changed file. The All list doesn't show deleted files: it lists what is on disk.
- **Tree keys** follow vi and NERDTree, and work only while the tree has the keyboard: j / k move down / up, like the arrow keys, and stop at the last and first rows instead of wrapping around; l / h expand / collapse the selected directory; o or Enter toggles a directory or opens a file (above); g o opens a file without leaving the tree; p selects the parent directory and x selects and collapses it (both do nothing on a top-level row); g g and G select the first and last row; R reads the shown list again.
- **Refresh:** R on the All list lists the directory again, off the main thread, keeping open directories and the selection where they still exist, and updates the file count. A failure shows `codey: <message>` in the status bar and keeps the old list. R on the Changed list reads it from git again, as ⌘0 does. The shown file is not re-read by R; the watcher keeps it current. With the watcher, R is only needed if watching couldn't start.
- **At launch** (for `codey <DIR>`) the first row is selected, the tree has focus and no file is open: the right side says `Select a file` (or `No files` for an empty listing).
- **Layout:** the tree is 260 px wide (or its saved width, see Remembered between runs) and keeps its width when the window resizes; drag the divider to resize it (140 to 600 px). Rows are compact, after JetBrains' project tree: 24 px high, 13 px text in the UI font, 19 px of indent per level, a chevron before each directory, and file names lined up with the names of the directories beside them.
- **Language** is detected per file as usual; `--lang` applies to every file opened.
- **Quick open:** ⌘O (Ctrl+O elsewhere) shows a panel over the top of the window, centred, 640 px wide (less, with a 16 px margin, in a narrower window) and 400 px high: a field with the keyboard, and a list below it.
  - **Matching** is by file name, over the files of the All list (the list as last read, at launch or by R). The field's characters must appear in the name in that order, ignoring case and spaces. Matches at the start of the name or of a word (after `_`, `-`, `.` or a space, at an upper-case letter after a lower-case one, at a digit after a non-digit) and runs of adjacent characters rank higher, and skipped characters cost a little, so `sam` and `ammu` both find `StrategyAmmunition.cpp`. A name that is the whole text, with or without its extension, comes first. Ties go to the shorter name, then the shorter path, then the path in byte order. With a `/` in the text, the part before the last one must match the file's directory the same way: `src/view` finds `src/viewer.rs`, not `tests/viewer.rs`. At most 500 rows are listed.
  - **Rows** show the file name, its matched characters in bold in the theme's highlight colour, then its directory in muted text. The first row is selected after each change to the text.
  - **Empty field:** the files opened earlier in this window, most recent first, without the shown one (at most 50), so Enter goes back to the previous file. With none, the list says `Type part of a file name`; text that matches nothing says `No matching files`.
  - **Keys:** ↓ / ↑ move the selection, stopping at the last and first rows; so do ⌘J / ⌘K (Ctrl+J / Ctrl+K elsewhere), vi's j / k with a modifier so the letters still type. Page Down / Page Up move it by as many rows as the list shows (13 at the panel's height), stopping at the ends too. Enter (or a click on a row) opens the selected file as `o` does: it is shown, selected in the shown tree, and given the keyboard; one that can't be shown leaves the keyboard in the tree. Escape closes the panel and gives the keyboard back to where it was. A click outside the panel, or a key that moves the keyboard elsewhere (⌘1, F7), also closes it. ⌘O while it is shown gives it the keyboard again.
  - **Speed:** matching is done on each keystroke, in the UI thread: about 10 ms on 20,000 files for one character in a release build, under 2 ms once the text is a few characters long.
- **Go to Symbol:** ⌘R (Ctrl+R elsewhere), with a file shown, opens the quick open panel over the shown file's symbols: its functions, methods, classes, structs, enums, traits and interfaces, `impl` blocks, modules, macros, type aliases, top-level constants and properties, C and C++ member variables, C++ namespaces, and Markdown headings (see the language table).
  - **Reading them:** `symbols.rs` parses the file with the language's tree-sitter grammar and runs the `tags.scm` query the grammar ships (the one GitHub's code navigation uses), keeping only its `@definition.*` captures, plus a few patterns of codey's own where it misses things. A name matched by two patterns is one symbol, with the narrower definition's kind. A function directly inside a class, struct, trait, interface, `impl` or extension is a method. Constants and properties inside a function are locals and left out. C and C++ fields are listed for plain, pointer, array and (C++) reference declarators; several declared together (`int A, B;`) are siblings. In C and C++, forward declarations (`class Foo;`) are left out, and so are "functions" named like macros, in capitals or starting with a capitalised word and an underscore (Unreal's `UPROPERTY()`, `GENERATED_BODY()`, `DECLARE_DELEGATE_OneParam(...)`), which the grammar can't tell from declarations; a real function named that way is lost too. A `.h` file is highlighted as C but its symbols are read with the C++ grammar, which parses C too, so C++ headers list their classes and methods. A symbol's scope is the definitions it sits inside (a Markdown heading's is the headings above it with a lower level). Code that doesn't parse still lists what does.
  - **When:** each time a file is shown or read again by the watcher, in the background, after the file is on screen; a newer read cancels an older one. A ⌘R before they arrive says `Reading symbols…` and fills in when they do. Nothing else waits for them. Reading 200K lines of Rust (57K symbols) takes about 270 ms in a release build, off the main thread. A file over the large-file cutoff says `No symbols: the file is too large`; a language without symbols says `No symbols for TOML`.
  - **Rows** show the kind (`fn`, `method`, `struct`, `impl`, `h2`…) in a muted column, the name, the scope in muted text (`impl Shape for Square`, `Title › Part one`), and the 1-based line number on the right.
  - **Empty field:** every symbol in file order, the last one starting at or above the cursor's line selected and scrolled into view. Typing matches the name the way quick open matches a file name (no directory part: `/` is an ordinary character), best first, ties to the shorter name, then the earlier one. With none, the list says `No symbols in this file`; text that matches nothing, `No matching symbols`.
  - **Keys** are quick open's. Enter (or a click) puts the cursor on the symbol's line, three lines below the top like a `--line` target, and gives the file the keyboard; with the diff pane shown, it swaps back to the editor first. ⌘R while it is shown gives it the keyboard again; ⌘R over quick open (or ⌘O over Go to Symbol) replaces the panel.
- **Changed files:** ⌥F7 / ⇧⌥F7 open the next / previous file of the Changed list after the open one (in the order it lists them, read from git again), at its first change, passing over files that can't be shown or have no marks, and select it in the shown tree. With no file open they start at the first / last. At either end they do nothing.
- **Breadcrumb:** the right end of the status bar shows the symbol the editor's cursor is in, with its scope: `impl Shape for Square › area`, `UDebugPanelWidget › ApplyCell`, `Title › Part one`. It is the innermost symbol whose lines include the cursor's: a definition with its body (a C or C++ function's body too, and an out-of-line method `void Unit::Tick() { … }` reads `Unit › Tick`), a field's or declaration's own lines, a Markdown heading's section up to the next heading of its level or above. It follows the cursor, working only when the cursor changes lines (a scan of the symbols, well under a millisecond for thousands of them). It is empty outside any symbol, for files without symbols, until the symbols are read, and while the diff pane is shown (its cursor is a different one). Long ones are cut off at the left edge of the right region.
- **Go to Symbol in Repository:** ⇧⌘R (Ctrl+Shift+R elsewhere) opens the quick open panel over the symbols of every file in the All list, matched by name as ⌘R matches them. A row shows the kind, name and scope, and the file name and line at the right; Enter (or a click) opens the file with the cursor on that line, as ⌘R's Enter does, and selects it in the tree. At most 500 rows are listed. The empty field says how many symbols there are in how many files.
  - **The index** is read the first time it is needed (⇧⌘R, ⌘B, or a ⌘-hover), in the background, parsing on up to eight threads; until then the panel says `Reading symbols…`. It covers the files of the All list (so not ignored files, and at most `dir::MAX_FILES`) in a language with symbols, as their names say (no shebang sniffing), up to 2 MB each. Unreadable and binary files are left out. When the watcher reports a change, the index is marked stale, and the next use reads it again, parsing only files whose size or modification time changed; the old one is used meanwhile. Searching runs in the background too, so typing never waits on it. On Unreal's `Engine/Source/Runtime` (18K files, 535K symbols) the first read takes about 3.5 s, reading it again with nothing changed about 190 ms, and a search about 25 ms; on a 900-file game project, 200 ms, 13 ms and under 1 ms.
- **Go to definition:** ⌘B (Ctrl+B elsewhere) with the editor focused looks up the name at the cursor (letters, digits and `_`), and ⌘-click looks up the one clicked. Holding ⌘ over a name with a definition underlines it, as a link. The definitions are the index's symbols of exactly that name, leaving out the one being asked from (on `fn helper`, ⌘B looks for another `helper`); those in the shown file are listed first. One goes straight there (as Go to Symbol in Repository's Enter does, swapping the diff pane for the editor); several are listed in the panel to choose from, filtered by typing part of the file's path; none says `No definition of helper found`. Matching is by name alone: a call to `Tick` lists every `Tick`. ⌘B waits for the index if it is being read, saying `Reading symbols…`, and goes straight there if one is found.
- **Back and forward:** ⌘[ goes back to where the last jump left from, and ⌘] forward again after it (Ctrl+Alt+← / → elsewhere, since Alt+← / → move by word; in the editor they replace its outdent and indent, which a read-only view has no use for). A jump is opening another file (from the tree, quick open, F7 or ⌥F7 into another file, or a request from the command line or Finder) and going to a line by Go to Symbol, Go to Symbol in Repository or Go to definition; moving the cursor otherwise (vi keys, find, F7 within the file) is not. Before each jump the window keeps the file, the cursor's line and column, and how far down the view that line was, so going back puts the view where it was, in the diff pane if it is shown. A new jump forgets the places ⌘[ left behind. A place on the same line of the same file as the last one replaces it, and the oldest of more than 100 is forgotten. Going back to a file that can no longer be shown shows why, as opening it would. The history belongs to the window and is not kept between runs.
- **Last file:** Ctrl+Tab (on every platform) opens the file shown before the shown one, the first of quick open's empty-field list, so pressing it again comes back: two files can be swapped back and forth. Each comes back with the cursor and view where they were when it was left. It is selected in the shown tree and gets the keyboard, as quick open's Enter does, and it counts as a jump for ⌘[. With no file opened before, it does nothing.
- **Branch:** inside a git repository the right end of the status bar shows what its working tree has checked out, whatever file or tab is shown, the diff pane included: the branch (`main`, `feature/x`); in a linked worktree, `worktree <name> · <branch>`, or `worktree <name>` when the two match (the name is the worktree's directory under `.git/worktrees`, normally its folder's name); `detached 1a2b3c4` (the commit, 7 characters) on a detached `HEAD`; and ` (rebasing)` or ` (merging)` after it in the middle of one, a rebase showing the branch being rebased. A repository with no commits shows the branch its first commit will go on. It is read from the files in the git directory (`HEAD` and a few others), not by running git, and read again whenever the watcher sees `HEAD` or the working tree change, so switching branches, in the window's terminal or elsewhere, shows within a moment. Outside a repository there is nothing there.
- **Title:** the directory's path, with `~` for the home directory: `~/src/codey`. It stays so whatever file or tab is shown. **Status bar:** `18 files · ignored files hidden` (the note only when the list came from git) until a file is shown, then that file's normal status.

### Terminal

The file shares its place with a terminal, to run a command-line agent (Claude Code) or anything else beside the code it changes.

- **Two tabs** sit above the file, always: **Code**, named after the open file (`Code` before one is open), and **Terminal**, always named so (titles the shell sets are ignored). Both are 120 points wide, so they don't shift as the file changes; a file name too long for that ends in `…`. The shown one is underlined. Clicking a tab shows it and gives it the keys.
- **⌘T** (Ctrl+Shift+T elsewhere, since Ctrl+T belongs to the shell; View ▸ Terminal) shows the terminal and gives it the keys, from anywhere; pressed in the terminal it does nothing more. **Ctrl+`** (on every platform, as in VS Code; View ▸ Toggle Terminal) shows the terminal, or goes back to the file, giving the keys to the one shown.
- **The shell starts lazily**: the first time the Terminal tab is shown, never with the window. It is the user's login shell (`$SHELL`), started in the listed directory with `TERM=xterm-256color`, `COLORTERM=truecolor`, `TERM_PROGRAM=codey` and `FORCE_HYPERLINK=1` (programs that look up the terminal in a list before writing links, Claude Code among them, don't know codey). It keeps running while the file is shown and is hung up when the window closes. If it can't start, the status bar says why and the file stays. When it exits, the tab says so, and Enter starts a new one.
- **Whatever gives the file the keys shows Code**: opening a file (from the tree, quick open, ⌘B, ⌘[ / ⌘], Ctrl+Tab), F7 and Alt+F7 from the tree or file, ⌘D, ⌘R and Enter. Esc in the tree gives the keys to the tab shown.
- **Keys in the terminal go to the shell**, as xterm sends them: arrows, Home/End, Page Up/Down, F1–F12 and the modifier forms, Ctrl+letter, Tab and Shift+Tab, F7, Ctrl+Tab. Option is Meta (Esc then the key) for now, so it doesn't type accented characters. Only ⌘ shortcuts (⌘T among them) and Ctrl+` stay with the window. ⌘V pastes, bracketed when the program asks.
- **Drawing**: `alacritty_terminal` keeps the screen and 10,000 lines of scrollback; codey draws only the visible rows in the code font, one cell per character (two for a wide one). The terminal is black with white text (`#FFFFFF`, as iTerm2 draws it) in light and dark mode alike; programs can change both (OSC 10/11). Colours: iTerm2's default 16-colour palette, 256 colours and truecolour; bold, italic, underline, dim and inverse. The block cursor is drawn white while the terminal has the keys, outlined otherwise, and not at all when the program hides it. The scroll wheel and trackpad scroll back (a trackpad's small moves add up to whole lines), or go to the program as below, or as ↑ / ↓ to a full-screen program that doesn't ask for the mouse; Shift+scroll always scrolls back. Typing returns to the bottom. A scrollbar is always shown at the right edge, 12 points wide: a faint track and a light thumb whose length is the screen's share of the scrollback (never under 24 points) and whose place is the view's; with no scrollback (a new shell, a full-screen program) the thumb fills the track. Dragging the thumb scrolls back, and a click on the track moves the thumb's middle there and goes on as a drag. The scrollbar is codey's: clicks on it never go to the program or select. The pointer is an arrow over it.
- **Selection**: the mouse pointer is an I-beam over the terminal. Dragging selects text, by character; a double click selects a word and a triple click a line, and dragging after either goes on by words or lines; Option-drag selects a block (columns). Shift-click moves the end of the selection. Dragging above or below the rows scrolls the view (one line every 50 ms) and keeps selecting. Selected cells get a blue background (`#264F78`, VS Code's) under their own text colour. A click without a drag clears the selection, as do typing, pasting, and output that overwrites it; scrolling keeps it. ⌘C (Ctrl+Shift+C elsewhere) copies it, wrapped lines joined; with nothing selected it does nothing. The drag is followed across the whole window, so it doesn't end at the terminal's edge.
- **Mouse reporting**: a program that asks for the mouse (xterm's modes 1000, 1002 and 1003, encoded as SGR 1006, UTF-8 1005 or the original bytes) gets the left, middle and right buttons pressed and released, drags (1002) or every move over the rows (1003), the wheel (one report a line) and Shift, Option and Ctrl with them, at the cell under the pointer. This is how Claude Code's fullscreen mode, vim and less scroll. A drag that leaves the terminal is reported at the nearest cell. While a program has the mouse, the pointer is an arrow and a click doesn't select; holding Shift keeps the mouse for codey, to select and scroll back as above.
- **Program status**: a program in the terminal can say whether it is working, waiting on the user, done or failed with the [OSC 7501 Program Status Protocol](https://control-codes.page/proposals/osc-7501/). Claude Code (2.1.295 and later) does this, and so do Codex, opencode and other agents. The terminal answers the program's query (`OSC 7501 ; ?`) that it supports the base states and kinds, and a dot after "Terminal" on the tab shows the report that most needs the user: amber while one waits on the user (a permission, a question, a sign-in), red after an error, grey while one works, green once one is done; none while idle or with nothing reported. It shows whichever tab is in front, so Claude asking for permission is seen from the Code tab. A key typed in the terminal clears done and error (the user has seen them); a new prompt (OSC 133 ; A) or the shell exiting clears working, waiting and idle; a reset (`ESC c`) clears everything. `alacritty_terminal` drops OSC codes it doesn't know, so the pty thread scans the output for these as it reads it, before the parser: it looks only for ESC, so ordinary output costs one pass, and a sequence is at most 4 KB. The title, progress and message of a report are kept but not shown yet.
- **Links**: a link a program writes (OSC 8: text with an address hidden behind it, as Claude Code writes file paths and web addresses) is underlined, every cell of it, and the pointer becomes a hand while ⌘ (Ctrl elsewhere) is held over it; pressing or letting go of ⌘ with the mouse still updates it. ⌘-click follows it, even when a program has the mouse: a `file:` link to a file under the listed directory shows it in the Code tab, at the line written after the path (`path:12`, `path:12:5` or `#L12`; the column is ignored), and is a jump for ⌘[; a file elsewhere, and `http:`, `https:` and `mailto:` links, go to the system, to open in their app or the browser. Other schemes open nothing and the status bar says `Can't open <scheme>: links`, since the program, not the user, chose where they go. Links aren't drawn differently without ⌘ (programs colour their own).
- **Links in plain text**: where no program link is under the pointer, ⌘ also underlines a path or web address written as plain text, as a compiler or a program drawing its own screen (Claude Code's fullscreen mode) prints them. The word under the pointer is read (letters, digits and `/._-~+@%=:#?&`, with a trailing `.`, `:`, `?`, `&`, `#` or `=` left off, across rows the line wrapped onto), with its place written as for `file:` links (`src/main.rs:40`, `:40:5`, `#L40`). It is a link if it starts with `http://` or `https://`, or if it names a file that exists: relative to the listed directory (where the shell started; a `cd` isn't followed), absolute, or under `~/`. A directory, or a word that isn't a file, is not a link. ⌘-click opens it as a program's link to the same place would. Finding a link reads the line under the pointer and checks one path on disk, only while ⌘ is held, so hovering costs next to nothing.
- **⌘-click is codey's**: a ⌘-click (Ctrl elsewhere) over the rows is never reported to a program that takes the mouse, link or not, so in a full-screen program it can't also act there. Without a program taking the mouse, a ⌘-click that isn't on a link selects as a click does.
- **Not yet**: IME, following the shell's `cd` for plain-text paths, a choice for Option, more than one terminal, and the terminal in a single-file window.

### Running a script

- **⌘G** (Ctrl+G elsewhere; View ▸ Run Script…), from anywhere in the window, the terminal included, shows a small panel where quick open shows (no field, as tall as its rows) listing `./run.sh` and `./unreal-editor.sh`, the first selected. ↓/↑, j/k or ⌘J/⌘K (Ctrl+J/Ctrl+K elsewhere) move the selection, Enter or a click runs the selected script in the listed directory, and Escape or a click outside closes the panel, giving the keys back. ⌘G while it is shown gives it the keys again; over another panel it replaces it. Both are listed whether or not they exist; the list is fixed in `run.rs` for now.
- **The script** is meant to start an app and return, so it runs in the background and its output isn't shown. It runs through the user's login shell (`$SHELL -l -c 'exec ./run.sh'`), so it gets the same `PATH` as the terminal even when codey was started from the Dock; its standard input and output go nowhere.
- **The status bar** says `Running ./run.sh…`, then `Ran ./run.sh` when it exits 0, or `./run.sh failed (exit 3): <the last line it wrote to standard error>` (with the chosen script's name). Without the file it says `No ./run.sh in this folder`; a script that isn't executable fails with exit 126. Standard error is kept in a temporary file rather than a pipe, so a program the script leaves running, which inherits it, doesn't hold up the result. ⌘G again while one runs starts another.
- **Not yet**: choosing the scripts (a config file), and showing what a script prints.

### Watching for changes

The window watches `DIR` (FSEvents on macOS, through the `notify` crate) and, in a repository, the git directory's `index` and `HEAD` when that directory is outside `DIR` (a subdirectory of the repository, or a worktree). Changes are taken in 100 ms after the last of a burst, so a save written in steps or a checkout is handled once. git and file reads run off the main thread. If watching can't start, the window works as before and R refreshes by hand.

- **The shown file**, when it changes on disk, is read again and shown with the cursor on the same line and column (the last line, if the file got shorter) and the view scrolled as it was. Lines are kept by number, so lines added above the view move the text down. Change marks, the status bar and, while shown, the diff pane (its cursor and view kept the same way) follow. A write that leaves the text and its `HEAD` version as they were changes nothing on screen. Committing, staging or switching branches reads it again too, so its marks follow `HEAD`.
- **Deleted:** a file `HEAD` has is shown as deleted files are in the Changed list: its `HEAD` version marked as removed, with ` · deleted` in the status bar and the cursor kept on its line. Any other file (untracked, or outside a repository) keeps its last text, with ` · deleted on disk` added to the status bar. If the file comes back (as an editor's save by rename does), it is read again and the note goes. A file that is still there but can no longer be shown (now binary, too large, unreadable) is replaced by the reason, as opening it would show; it is shown again once it can be.
- **All list:** a file appearing or going, a directory moved in or out, or any `.gitignore` changing lists the directory again, as R does (open directories and the selection kept). Edits to listed files don't. Changes inside ignored directories (`target/`, `node_modules/`), inside `.git`, and to paths a listing has already left out (an ignored `*.log`, an empty directory) are passed over, so a build or a log being written doesn't list the directory again and again. The ignored directories are asked of git when the window opens and again when listing finds nothing new (a first build's `target/`). In a listing cut off at 20,000 files, new files past the cutoff are not noticed.
- **Changed list and change letters:** any change outside ignored directories, and staging or committing, reads the changed files from git again, whichever list is shown, so the All list's letters stay current. In the Changed list, directories closed by hand stay closed and the selection stays on its file (else the shown file); an unchanged list is left alone. Outside a repository nothing is read until the Changed list is shown.

## Diff pane

⌘D (Ctrl+Shift+D elsewhere) replaces the editor with the diff pane: the shown file's `HEAD` version on the left, the working tree on the right. ⌘D again brings the editor back. Only the right side changes; the tree stays as it is. Ctrl+D is vi's half page down, hence the shift off macOS.

- **Which files:** the same comparison as the gutter's change marks: the file on disk against its `HEAD` version, staged and unstaged together. It is the same line diff, made once when the file is loaded (off the main thread) and kept with it, so ⌘D doesn't diff the file again: it only works out the padding and the word-level highlights (see Inline highlights). A file `HEAD` doesn't have (new, untracked, no commits yet) has an empty left side, headed `HEAD (no file)`. Rename detection doesn't apply. For a file without a `HEAD` comparison (outside a repository, ignored, a `HEAD` version that is binary or too large) ⌘D does nothing. A file can't show an empty right side: deleted files aren't in the tree.
- **The toggle stays on:** a file opened while the diff pane is shown opens as a diff, at its first change. A file without a `HEAD` comparison shows in the editor; the next one that has one shows as a diff again.
- **Position:** ⌘D keeps the cursor's line where it is on screen. Into the diff, the working-tree side gets the editor's cursor (line and column); back, the editor gets the cursor of the focused side (from the `HEAD` side, the working-tree line on the same row). The keyboard stays where it was: if the editor (or the diff) had it, the other side takes it; if the tree had it, the tree keeps it.
- **`codey --diff [PATH]`** opens with the pane shown. `PATH` defaults to `.`. For a directory it opens Directory mode with the tree as usual (the All list) and the first file of the Changed list (in its order) that can be shown and still differs from `HEAD` open, selected in the tree, scrolled to its first change, and focused. For a file it opens that file's repository the same way, with that file. The window starts 1400×800, or its saved size. Errors, before the window opens: not a git repository (also for an ignored file) or git failing, exit 1; no changes, exit 1; every changed file binary or too large, exit 3.
- **Loading:** the `HEAD` version is read with the file (it is what the change marks come from). The diff is worked out when the pane is first shown for that file, then kept until another file opens, so toggling back and forth doesn't redo it.
- **Layout:** two read-only editors with the same settings as the normal view, each under a header (`HEAD` / `Working tree`). Removed lines have a red band on the left, added lines a green band on the right. Within a change that has lines on both sides, the words that differ get a darker band of the same colour (see Inline highlights). The line with the cursor on each side has the editor's current-line band, except on a changed line, where the band would hide the change: there that line's red or green is drawn darker instead, still lighter than the changed words. The shorter side of each hunk is padded with blank rows (no line numbers) so unchanged lines stay level. Padding counts display rows, not lines, so it holds when Markdown wraps: a change is padded by the difference in rows its two sides take, and an unchanged line that wraps to fewer rows on one side (the panes can differ in width by a pixel, and in line-number width) gets blank rows below it. Each side wraps its text while it is laid out; after any frame in which either side's rows moved (a new file, a resize), both sides work out their padding again, which settles within a frame or two. F7's change positions, and ⌘D's line positions in a wrapped file, use the current rows the same way.
- **Scrolling** is linked: the side that last got a scroll or click (by the event's position, so it works before the mouse has moved), or the focused side when scrolled from the keyboard, leads; the other follows vertically and horizontally. This includes the editor scrolling itself to reveal the cursor: that scroll lands while the next frame is laid out and the editor doesn't announce it, so after any change on either side the view checks both sides again two frames later.
- **Opening at a change:** with `--diff`, or a file opened while the pane is on, both sides scroll to the first change, with 3 lines of context above it, and the cursor goes to the start of that change, so keyboard movement starts from what is on screen.
- **Change navigation:** F7 scrolls both sides to the next change and Shift+F7 to the previous one, placed like the first. A change is a run of removed and/or added lines between unchanged ones. "Next" is relative to the current scroll position, so it works after scrolling by hand. A change that the view can't scroll to any further (near the end of the file) is passed over. Past the last change F7 moves on to the next changed file at its first change, and before the first change Shift+F7 to the previous file at its last change, as in the editor. At the last change of the last file (or the first of the first) the key does nothing. Each jump also puts the cursor at the start of that change on the focused side (for a change with nothing on that side, the line after it).
- **Language** is the file's, as in the editor; `--lang` overrides it. The large-file cutoff is the working-tree file's.
- **Title:** unchanged (the directory). **Status bar:** language · `−removed +added` · encoding.
- The diff is line based (Myers, via the `similar` crate) and gives up looking for a minimal diff after 2 s.
- **Inline highlights:** each change with lines on both sides is diffed again by token: runs of letters, digits and `_`, and single other characters. Spaces and tabs are not tokens: every space matches every other, so they would steer the diff towards lining up spaces instead of words, and a clause moved within a sentence would look like a rewrite. The changed tokens on each side get the darker band, and so do the spaces between two unchanged tokens (or at either end of the change) where they differ. It covers the whole change at once, so it works when 2 lines become 3, and each band stays on one line, without the newline and without the spaces at its ends (unless it is only spaces, so a whitespace-only edit still shows). A change whose unchanged text (ignoring whitespace) is under 30% of the whole was mostly rewritten and gets no inline bands, only the line bands. Pure additions and removals get none either. To stay fast, a change over 16 KB on either side is skipped, and all of a file's inline diffs together stop after 200 ms; later changes get no inline bands.

## Remembered between runs

codey keeps each kind of window's size and position, and the tree's width, in a small text file: `~/Library/Application Support/codey/state.txt` on macOS, `$XDG_STATE_HOME/codey/state.txt` (default `~/.local/state`) elsewhere. `CODEY_STATE_DIR` names another directory for it.

- **Kinds:** a window (`codey FILE` or `codey DIR`) and a `--diff` window keep their own frames, since they want different sizes. ⌘D doesn't change a window's kind. The tree's width is one setting for every window. A `file` frame saved by older versions is kept in the file but no longer used.
- **What a frame is:** the top-left corner, in points from the top left of the display the window was on; the size of the content, without the title bar (what a window opens with); the display, by its UUID, which lasts across restarts; and whether the window was maximized. A fullscreen window is saved as the window it returns to.
- **Reading** happens each time a window opens, so a new window opens where the last of its kind closed: one small file, no measurable cost. A missing or unreadable file, or an unreadable line in it, is ignored: that setting falls back to its default, with no message.
- **Using a frame:** only if its display is connected (the main display, for a frame saved without one) and the frame still fits there: at least 400×300, its top edge on the display, and at least 100 points of its title bar on screen. Otherwise the window opens at its default size, centred on the main display. A saved tree width is clamped to 140–600.
- **Writing** happens as each window closes (⌘W, the red button), and for every window still open as the app quits (⌘Q): the file is read again, that window's kind and the tree's width are updated, and it is written beside and renamed into place, so other kinds' frames are kept and a reader never sees half a file. With several windows open, the last to be saved wins. A failure to write prints `codey: <path>: <message>` on stderr; the exit code stays 0.
- **Open windows:** `Codey.app` keeps the list of its open windows in `session.txt`, beside `state.txt`, one window a line with tab-separated fields: the folder, the shown file (relative), the cursor's line, `diff` if the diff pane is on, and the window's frame as above. Empty fields mean none; unreadable lines are skipped. It is rewritten whenever a window opens or closes, so a crash leaves a recent list, and as the app quits, with each window's file and line as they are then. Closing the last window (which quits the app) leaves the list empty, so the next launch asks what to open, as other Mac apps do.
- **Scripted runs** (`--script`) neither read nor write it unless `CODEY_STATE_DIR` is set, so their screenshots don't depend on earlier runs. The runner saves before it exits, as a quit would.

Example:

```
window dir 120 80 1280 800 display=37D8832A-2D66-02CA-B9F7-8F30A301B230
window diff 200 100 1400 800
tree 300
```

`session.txt` (tabs shown as `→`):

```
/Users/me/Code/codey→src/viewer.rs→212→→120 80 1280 800 display=37D8832A-2D66-02CA-B9F7-8F30A301B230
/Users/me/Code/khanjar→docs/MAIN_MENU.md→40→diff→200 100 1400 800
```

## Code layout

```
codey/
├── Cargo.toml
├── macos/Info.plist  # the bundle's, with @VERSION@ filled in by scripts/bundle.sh
├── macos/icon.png    # the app icon, 1024 px; bundle.sh makes codey.icns from it
├── scripts/bundle.sh # build (and --install) Codey.app
└── src/
    ├── main.rs       # clap args, path:N parsing, which role (app, handoff, own window), map errors → exit codes
    ├── open.rs       # a path or request → what a window shows: resolve and check, list, load
    ├── handoff.rs    # the codey:// URL, file URLs, finding the bundle, `open -a`
    ├── file.rs       # LoadedFile { name, path: PathBuf, text, lossy: bool }; validates bytes
    ├── language.rs   # detect(path, first_line, override) -> Option<&'static str>; --lang names
    ├── link.rs       # terminal links: where a file:// URI (with :line) or web address goes, and links found in plain text
    ├── dir.rs        # the files under a directory as a tree (from git, or by walking)
    ├── git.rs        # changed files, a file's HEAD version; via the git CLI
    ├── diff.rs       # line diff → changed ranges and padding per side (and line ↔ row), and gutter change marks
    ├── vi.rs         # vi motions (w, W) over chars
    ├── fuzzy.rs      # quick open's matching: a query against file (or symbol) names, ranked, with the matched ranges
    ├── index.rs      # every listed file's symbols, read in parallel and again only where files changed
    ├── quick_open.rs # the quick open panel: field, rows, keys; lists files (⌘O), symbols (⌘R, ⇧⌘R), definitions (⌘B) or, without the field, scripts to run (⌘G)
    ├── symbols.rs    # a file's definitions from its tree-sitter grammar and tags query, with kinds and scopes
    ├── state.rs      # window frames and tree width saved between runs: the file, and whether a frame fits
    ├── watch.rs      # the directory watcher, and what a changed path means for the window
    ├── config.rs     # what a window is opened with: ViewerConfig, DirConfig and the loaders (plain data)
    ├── run.rs        # ⌘G: the scripts to choose from, running one in the background, and what the status bar says about it
    ├── program_status.rs  # OSC 7501: finding status reports in the terminal's output, and the records they leave
    ├── viewer/       # everything GPUI, apart from quick open
    │   ├── mod.rs        # shared imports; each file starts with `use super::*`
    │   ├── app.rs        # run, the open windows, saving frames and the session, requests from outside
    │   ├── keys.rs       # actions, key bindings, menus
    │   ├── editor.rs     # new_editor, change marks and F7, vi scrolling and motions, fonts and theme
    │   ├── cursor.rs     # the block cursor and the canvases painted over an editor
    │   ├── file_pane.rs  # FilePane: one file, or its diff in its place
    │   ├── diff_pane.rs  # DiffPane: two linked editors, padded level
    │   ├── terminal.rs   # TerminalView: the shell on a pty (alacritty_terminal), its rows painted, keys to bytes
    │   ├── dir_view.rs   # DirView: the tree beside a FilePane or the terminal, its lists, opening files, the watcher
    │   └── dir_view/jumps.rs  # quick open, Go to Symbol, definitions, back/forward, Ctrl+Tab
    └── walkthrough.rs  # dev-only script runner (`walkthrough` feature): keystrokes in, screenshots out
```

- `file.rs`, `language.rs`, `git.rs`, `diff.rs`, `dir.rs`, `vi.rs`, `fuzzy.rs`, `symbols.rs`, `index.rs`, `state.rs`, `watch.rs`, `handoff.rs`, `config.rs`, `program_status.rs` and `run.rs` have no GPUI dependency and are unit-tested.
- `main.rs` does everything that can fail *before* calling into GPUI or handing off, so errors always reach the terminal.

## Cargo.toml

`gpui-kit` is pinned exactly (`=0.12.0`) and `Cargo.lock` is committed, because GPUI makes breaking changes often. Features: `tree-sitter` plus one `tree-sitter-<lang>` per language in the table (`markdown` also needs `tree-sitter-markdown-inline`; JSON is built into `tree-sitter`). The release profile uses thin LTO.

`tree-sitter` and the grammar crates for the languages with symbols (`tree-sitter-rust`, `-swift`, `-c`, `-cpp`, `-python`, `-javascript`, `-typescript`, `-go`, `-bash`, `-md`) are also listed directly, at the versions gpui-kit already compiles, so `symbols.rs` can use their grammars and `TAGS_QUERY` without GPUI. Keep their versions in step with `Cargo.lock` when gpui-kit changes, so each crate is compiled once.

`alacritty_terminal` runs the terminal tab's shell on a pty and keeps its screen; codey draws it with GPUI.

`lsp-types` (as gpui-kit compiles it) is listed to hand the editor's go-to-definition hook the locations it expects.

The optional `walkthrough` feature adds the `--script` and `--script-out` flags for UI testing (see Testing). It enables GPUI's `test-support` feature and is not part of a release build.

## Performance targets

- Window shows highlighted content within **300 ms** for a 5K-line file on an M-series Mac (release build).
- Scrolling stays at the display refresh rate on a 200K-line file.
- Handing off to the running app adds what `open -a` costs (tens of milliseconds); the window then opens without starting GPUI. The command line checks a request without listing the directory; the app lists it.
- Watching adds nothing to launch: git is asked for the ignored directories after the window opens, off the main thread. Reading a changed file again costs what opening it does.
- No key or click in a window waits on the disk or on git: opening a file, ⌘0, R and F7 into another file read in the background.
- Peak memory under **10×** the file size, plus baseline. Files over the large-file cutoff are plain text, so this target applies to them unhighlighted.

## Testing

**Unit (`cargo test`):**
- Language detection: each extension (including uppercase), filename, and shebang case (`env`, `env -S`, versioned interpreters); filename beats extension; `--lang` beats everything; unknown → plain text.
- File validation: missing, directory, empty file (allowed), NUL detection, size limit, invalid UTF-8 → lossy flag, CRLF normalized, BOM stripped. A missing file, or one below a path that became a file, counts as gone; a directory or a binary file doesn't.
- Opening errors: a directory that can't be listed, a file that can't be shown and a path that doesn't resolve each keep their path and cause, with the same messages as before; the window's loader tells a gone file from an unreadable one.
- CLI parsing: `path:N` when the path exists vs. doesn't; a file's root is its repository, or its directory outside one; a real filename containing a colon; `--line` overriding `:N`; `+N`; unknown `--lang` → exit 2.
- Large-file cutoff by size and by line count.
- Diff alignment: insertions, deletions, replacements, new/deleted files, trailing-newline differences; unchanged lines land on the same row on both sides; each hunk row is the first row of a change; a line's display row and the line at a row (padding rows give the line above), round-tripping. With lines of varied row counts (wrapping) on each side: unchanged pairs start on the same row, both sides end level, and each change starts on its hunk row; with one row a line, the layout is the unwrapped one.
- Inline highlights: the changed words on each side, across lines of one change; only spaces at the ends left out, whitespace-only edits and changed indentation kept; a moved clause left unmarked; rewritten lines and pure additions/removals get none; every range inside a changed line.
- Gutter change marks: added, modified and removed lines as byte ranges, including changes at the start and end of the text, a missing final newline, an added empty line, and new and emptied files.
- Git: the `PATH` git runs with gains the Homebrew directories it lacks, at the end; name-status parsing (including renames); a temporary repository with modified, deleted, untracked and binary files, and a pathspec narrowing the list; a repository with no commits; the checked-out branch for the status bar (a branch, before and after the first commit, a detached `HEAD`, two linked worktrees, one named as its branch, a rebase in progress, and none without a `HEAD`); one file's `HEAD` version (decoded like the file, empty for an untracked file, none for an ignored one); a deleted file's `HEAD` version, also when its directory is gone or its deletion is staged, and none for a file never committed; the git directory, and the ignored directories (not ignored files), also from a subdirectory; a git command that hangs is killed at its timeout. These tests are skipped if git isn't installed.
- vi motions: `w`, `W`, `b` and `B` over words, punctuation, empty and blank lines, Unicode, and the ends of the text; `b` from inside a word.
- CLI: `--diff` with and without a path; `--diff --line` → exit 2.
- Directory listing: directories before files, names ignoring case; the walk skips `.git` and empty directories; a missing directory is an error; in a temporary repository, ignored and deleted files are left out and a subdirectory lists only its own files; the changed list has modified, added, untracked and deleted files with their letters, and is relative to a subdirectory (skipped if git isn't installed).
- Saved state: format and parse round-trip (display id, maximized); bad lines skipped, the rest kept; tree width clamped; a frame fits its display only if large enough and with its title bar on screen; saving merges with the kinds already in the file and creates its directory. Open windows: the list round-trips (paths with spaces, a frame with its display, empty fields), unreadable lines and paths holding a tab are skipped, saving replaces the list, and it lives beside the state file.
- Watching: a changed path sorted into reading the shown file again, listing again and reading the changed list again: the shown file (even if ignored); an edited listed file and a directory; files and directories appearing and going; `.gitignore`; ignored directories, `.git` and paths outside; the git directory's `index` and `HEAD` and nothing else in it; a cut-off listing passing over unknown files; a path that listing again didn't list passed over until a `.gitignore` changes.
- Handoff: requests round-trip through the URL (spaces, `&`, `%`, non-UTF-8 directories); `file://` URLs with and without a host; unknown schemes, a missing or relative `dir`, line 0 and bad escapes are refused; a bundle is found only with `Contents/MacOS` and an `Info.plist`.
- Symbols: the breadcrumb at each line of Rust, C++ (a function's body, an out-of-line method), Swift and Markdown;
- Symbols: every language's query compiles; per language (Rust, Python, TypeScript and TSX, JavaScript, Go, C and C++, Swift, Bash, Markdown), the kinds, names, lines and scopes found, including methods inside `impl`s, classes, namespaces and extensions, `.h` read as C++ with Unreal macros and forward declarations left out, C and C++ fields (not the `Transient` of `UPROPERTY(Transient)`), trait and protocol methods, locals left out, and heading levels; code that doesn't parse.
- Index: the listed files with symbols, by language (`.h` as C++), leaving out text, JSON, empty and missing files; reading again parses only changed files and shares the rest, and drops deleted ones; parallel parsing keeps every result; the identifier at a cursor (start, middle, just past the end, numbers, Unicode, not inside a character). An ignored timing test reads a repository named by `CODEY_INDEX_DIR`.
- Quick open matching: characters in order ignoring case; only the name, not the directory; word starts and humps; whole names and prefixes first; ties by name then path length; a `/` matching the directory; byte ranges with non-ASCII names, merged when adjacent; very long names; symbol names matched whole.
- `tests/cli.rs` runs the binary: `--line` with a directory → exit 2.

**Walkthrough (`cargo test --features walkthrough`):**

A build with the `walkthrough` feature accepts `--script <file>` and `--script-out <dir>` (default `walkthrough-out`), for a file, a directory or `--diff`. It runs the script against the window, writes `<dir>/<name>.png` for each `shot` and one line per command to `<dir>/result.txt`, then exits: 0 if every command succeeded, 1 if any failed. A script that doesn't parse is reported before the window opens, exit 2.

| Command | Effect |
|---|---|
| `wait <seconds>` | Pause. |
| `key <keystroke>` | Dispatch a keystroke in GPUI syntax, e.g. `cmd-f`, `pagedown`. |
| `type <text>` | One keystroke per character, as if typed (into a focused field). `#` can't be typed: it starts a comment. |
| `click <x> <y>` | Left click at a position in window points from the top left. |
| `cmd-click <x> <y>` | The same with ⌘ held (Ctrl elsewhere). |
| `cmd-move <x> <y>` | Move the mouse there with ⌘ held (Ctrl elsewhere) and no button, as a ⌘-hover. |
| `drag <x1> <y1> <x2> <y2>` | Left button down at the first point, moved to the second in ten steps, then up. |
| `shot <name>` | Draw the window and save it as `<name>.png`. |
| `write <path> <text>` | Replace a file on disk with `<text>` (`\n` is a newline), relative to the working directory. For testing the watcher. |
| `remove <path>` | Delete a file on disk. |
| `quit` | End the run. A script also ends after its last line. |

The window stays hidden unless `CODEY_WALKTHROUGH_SHOW` is set. `tests/walkthrough.rs` runs `tests/walkthrough/smoke.txt` against a fixture and checks that every command succeeds, that each screenshot is highlighted (many distinct colours), and that page down and find each change the picture. It also runs `tests/walkthrough/vi.txt` and finds the current-line highlight (a full-width band in a column right of the text) in each screenshot, to check where the cursor lands: j/l/w on line 5, ⌃E pinning it to the top row, ⌃Y to the bottom row above the status bar, and / moving focus to the find bar (the band disappears). A diff test commits the fixture to a temporary repository, changes a line, runs `--diff` there (the tree, then the two sides) and checks that the removed-line band on the left and the added-line band on the right sit at the same height at launch, after ↓ then w, which once threw the sides out of step, and after ⌘D to the editor (no removed-line band left) and ⌘D back (the change at the same height as before), and that the changed word on that line has a darker band than the line on both sides. It also runs `tests/walkthrough/tree.txt` against a fixture directory and checks that moving the selection opens nothing while g o, o and a click open files, highlighted, that clicking a directory changes the tree, that ⌘0 and the All tab swap the list, that Esc and ⌘1 move the keys between the file and the tree, and that the tree keys (j, k, h, l, o, g o, p, x, g g, G, R) do what they say. No key in the script may go unhandled. A state test seeds a state file through `CODEY_STATE_DIR` (a directory window at 900×600 and a 400-point tree), opens a directory, and checks that the screenshot has the 900×600 proportions, that the tree ends 400 points in, and that the same values are saved back. A line test opens `sample.rs:60` and checks that the tree is shown and the current-line band is on the fourth row (three lines of context above line 60). A quick open test runs `tests/walkthrough/quick_open.txt` against the fixture directory and checks that ⌘O draws the panel, typing lists matches, Enter opens the selected one, the empty field lists the file opened before, Escape closes the panel and gives the file back the keys, ↓ moves the selection and stops at the last row, ⌘K and ⌘J move it back and forth, and a click outside closes it. A symbols test runs `tests/walkthrough/symbols.txt` on `sample.rs` and checks that ⌘R draws the outline, typing narrows it, Enter puts `struct Shape10` on the fourth row, ⌘R again selects the symbol at the cursor (the list scrolls), Escape closes the panel and gives the file back the keys, and ⌘R over quick open replaces it with the symbols. Page Down moves the selection further than ↓ and Page Up moves it back. A breadcrumb test runs `tests/walkthrough/breadcrumb.txt` on a copy of `sample.rs` outside any repository (in one, the branch would fill the right end) and checks the right end of the status bar: empty on line 1 (a comment), then text on `pub struct Shape10`, changing at its `impl` and again inside `area()`. A definition test writes a three-file repository (`main.rs` calls `helper()`, defined in `lib.rs`, and `shared()`, defined in `lib.rs` and `other.rs`), runs `tests/walkthrough/definition.txt` from `main.rs:2`, and checks that ⌘B on `helper` opens `lib.rs` (the tree's selection moves) with the cursor on its first row, that ⌘B on `shared` lists two definitions and Enter goes to the first, on the third row, that ⌘B on a definition draws the panel (its note), and that ⇧⌘R with `helpr` lists `helper` and Enter opens `lib.rs` on it. ⌘-hover and ⌘-click aren't covered: the runner has no modifier clicks or mouse moves. A word-back test opens `one`, an empty line and `three four` at line 3 and checks that $ then b, b, b, b land on line 3, line 3 (a different picture: `three`), the empty line and `one`, and that B is bound. A line-ends test opens a file with two long lines (300 and 400 characters) and checks that $ scrolls to the end of the first, j then goes on to the end of the longer one (the same picture as $ there), and 0 returns to the start (the same picture as before $). The current-line band can't be found behind lines that fill the width, so it compares whole screenshots. A navigation test runs `tests/walkthrough/navigate.txt` on the same repository and checks that after ⌘B into `lib.rs`, ⌘[ returns to `main.rs` with the cursor on its second row and ⌘] goes back to `lib.rs`'s first, and that after a new jump ⌘] does nothing and ⌘[ returns to the line the jump left from; then that Ctrl+Tab opens `lib.rs` on the line it was left at, and Ctrl+Tab again brings back `main.rs` exactly as it was. A gutter test opens a fixture changed against its commit (two lines added, one modified, one removed) and checks for one green, one blue and one red mark in the gutter, in that order, the green twice the height of the blue and the red shorter than a line. A watch test commits a 120-line file to a temporary repository on a branch named `main`, opens it at line 60, and changes the disk from the script: rewriting line 60 keeps the current-line band where it was and adds one blue mark and a change letter in the All list; a new file adds a row and a letter to the All list, and a row to the Changed list while it is shown; deleting the open file keeps the band and lengthens the status bar text left of the branch (the note). A deleted-file test deletes the committed fixture, opens it from the Changed list and checks for its letter, highlighted text with one long red gutter mark, and, after ⌘D, removed bands on the `HEAD` side and none on the other. A letters test opens a repository with a modified and an untracked file and checks that the All list shows a letter level with each, without anything else happening first. A terminal test runs `tests/walkthrough/terminal.txt` against the fixture directory with `SHELL=/bin/sh`, so the user's prompt doesn't matter, and checks that Ctrl+` shows the terminal, that typing a `printf` of a red background draws red cells, that a drag across a line paints the selection colour and ⌘C is handled, that a click clears it, that F7 and Ctrl+Tab leave it shown, that the terminal is black, that Ctrl+` goes back to the file as it was and ⌘T to the terminal with its screen kept, and that Enter after `exit` starts a new shell. A links test runs `tests/walkthrough/terminal_links.txt`: it prints an OSC 8 link to `alpha.rs:3` and checks that ⌘ over it changes the picture (the underline), moving off brings the picture back, and ⌘-click replaces the black terminal with the file. It clears the screen first, so the link is on the second row whether or not the shell prints a `Last login` line. It then prints `alpha.rs:3` as plain text, which ⌘ also underlines and ⌘-click opens. Last it turns on mouse reporting (`printf` of `?1000h` and `?1006h`, which the shell echoes back as text when it gets a report) and checks that a ⌘-click leaves the picture as it was while a plain click changes it. A run test opens a directory outside any repository whose `run.sh` and `unreal-editor.sh` each touch a file, and checks that ⌘G draws the panel and Escape removes it, that ⌘G then Enter runs `run.sh` (its file appears, and the status bar text changes), and that ⌘G, ↓ (which moves the selection; ⌘K and ⌘J move it back and forth) and Enter runs `unreal-editor.sh`. The editor's block cursor reappears after the terminal only once the cursor moves (no focus events), so the script moves it before comparing. The hidden window is never active, and GPUI sends no focus or blur events to an inactive window, so drawing that follows them (the block cursor, closing quick open when focus leaves it) isn't covered: a click outside quick open closes it through the click itself. A scripted run turns on reduced motion so that fades snap; without it a screenshot taken mid-fade differs from run to run. Repeat runs on one machine give identical screenshots. They are not compared to stored images, because that is untested across machines.

**Manual acceptance:**
1. `codey src/main.rs` opens the repository's tree with `src/main.rs` selected and shown, highlighted, with line numbers, and comes to the front.
2. `codey nope.rs` prints an error and exits 1; no window appears.
3. `codey .` opens a file tree; clicking a file or pressing o on it shows it, and dragging the divider resizes the tree.
4. `codey some.png` prints "binary file not shown" and exits 3.
5. `codey Makefile` and a shebang-only script are highlighted correctly.
6. `codey notes.xyz` opens as plain text; `codey --lang rust notes.xyz` highlights it as Rust.
7. A 200K-line generated file scrolls smoothly.
8. Toggling OS dark mode, then relaunching, picks the matching theme.
9. Typing in the editor changes nothing.
10. `codey /etc/hosts` (outside a repository) opens the tree of `/etc` with `hosts` selected.
11. `codey src/main.rs:40` and `codey --line 40 src/main.rs` open scrolled to line 40.
12. With `cargo run -- .` (no bundle), closing the window returns to the shell with exit 0 (`echo $?`).
13. A 20 MB file opens as plain text with the large-file note.
14. In a repo with an edited file, `codey --diff` opens the tree with that file side by side, scrolled to the first change, with red/green bands, darker bands on the changed words of an edited line, and blank padding rows that keep unchanged lines level.
15. Scrolling either side (trackpad, wheel, scrollbar, PgUp/PgDn) moves the other in step, vertically and horizontally. This includes scrolling the left side right after launch, with the pointer already over it and not moved.
16. An untracked file shows an empty left side headed `HEAD (no file)`.
17. In the diff pane, F7 steps down through a file's changes and then on into the next changed file at its first change; Shift+F7 steps back up and into the previous file at its last change. Both sides stay level, and F7 at the last change of the last file does nothing.
18. With JetBrains Mono NL installed, code is shown in it (otherwise in the theme's monospace font), and with Inter installed the tree, tabs and status bar are shown in it; the cursor is a block over the character under it.
19. h/j/k/l move the cursor; w/W jump forward by word and b/B back; 0 and $ go to the start and end of the line, scrolling sideways on a long one, and j after $ stays at line ends; / opens find; ⌃E/⌃Y scroll one line, the cursor staying put until it reaches the top or bottom edge, then riding along; ⌃D/⌃U scroll half a page with the cursor. In the find box (⌘F), typing h/j/k/l enters the letters. In the diff pane both sides stay level.
20. In `codey .` with several changed files, Alt+F7 opens the next one (Code tab, status, highlighting and, in the diff pane, bands all change, scrolled to its first change, selected in the tree) and Shift+Alt+F7 goes back; binary files are passed over; Alt+F7 at the last file does nothing.
21. `codey --diff` outside a repo prints "not a git repository" and exits 1; in a clean repo it prints "no changes" and exits 1.
22. In a repo, a file with added, edited and deleted lines shows green, blue and red marks between the line numbers and the text, matching `git diff HEAD`, and matching ticks on the scrollbar track; a file outside a repo has neither the marks nor a gap for them.
23. In `codey src/main.rs` (edited), ⌘D swaps the editor for the diff pane with the cursor's line at the same height, and ⌘D again swaps back the same way; the tree doesn't change. With the tree focused, ⌘D swaps the right side and the tree keeps the keys. With the pane on, opening another file in the tree shows it as a diff. ⌘D on a file outside git does nothing.
24. Resize and move `codey .`, drag the tree's divider, quit with ⌘Q, and run it again: it opens where it was, at that size, with the tree at that width; `codey src/main.rs` opens at the same size; `codey --diff` keeps its own size. The same after closing with the red button and with ⌘W. With the window on a second display, unplug it and relaunch: the window opens centred on the main display.
25. In `codey .`, ⌘O and part of a file name list it with the typed letters in bold; ↓ / ↑ (and ⌘J / ⌘K, Page Down / Page Up) and Enter open another match; ⌘O again with an empty field lists the file before, and Enter returns to it; Escape returns the keys to the tree or the file; clicking the editor closes the panel. The editor's block cursor disappears while the panel has the keyboard.
26. In `codey src/viewer/dir_view/jumps.rs`, ⌘R lists its symbols with the one at the cursor selected; typing `gtsym` finds `go_to_symbol`, and Enter jumps there with the editor focused; ⌘R on `SPEC.md` lists its headings, on `Cargo.toml` says there are none. With the diff pane on, ⌘R and Enter swap back to the editor at the symbol. Opening the panel on a 200K-line file shows `Reading symbols…` only briefly and doesn't stall typing in the field. The status bar's breadcrumb follows the cursor through `go_to_symbol` and out of it, disappears with ⌘D and comes back with ⌘D again; scrolling and holding j feel as before.
27. In a C++ project (an Unreal one), ⇧⌘R and part of a class name list it with its file and line, and Enter opens it there. Holding ⌘ over a method call underlines it; ⌘-click goes to its definition, or lists the header declaration and the `.cpp` definition to choose from. ⌘B does the same from the cursor, and on a name with no definition says so. The first ⇧⌘R in a large repository says `Reading symbols…` and then lists; later ones are instant; after saving a file with a new function from another editor, ⇧⌘R finds it. After a few ⌘-clicks, ⌘[ steps back through them to where each left from, with the view where it was, and ⌘] steps forward again; the File menu lists Back, Forward and Last File with their keys. Ctrl+Tab swaps between the last two files, each where it was left, whether the tree or the editor has the keyboard.
28. With `codey src/main.rs` open and scrolled, save the file from another editor (one that saves by writing a new file and renaming it, such as Vim, and one that writes in place): the text updates within a moment, the cursor and view stay on the same line, and the change marks follow; the same with the diff pane shown. `git commit` the file: its marks disappear. Delete it: the text stays and the status bar says `deleted on disk`; restore it with `git checkout`: it is shown again. Create a file: it appears in the All list without R; with the Changed list shown, it appears there too. Run `cargo build` with the window open: the tree doesn't flicker and the app stays idle afterwards.
29. After `scripts/bundle.sh --install`: `codey .` returns to the shell at once and a window opens; Codey has one Dock icon. `codey .` again brings that window forward instead of opening a second; `codey src/main.rs:40` there shows the file at line 40; `codey ~/other` opens a second window, offset from the first, still one Dock icon. The Window menu lists both. ⌘W one: the app keeps running; ⌘W the other: the app quits and leaves the Dock. `codey nope.rs` still prints its error and exits 1 without starting the app.
30. With Codey not running and no windows left open when it last quit, double-clicking it in Finder shows the Open panel, and cancelling it quits the app. With a window open, dropping a folder on the Dock icon opens it.
31. In a repo with an edited Markdown file (SPEC.md), the editor wraps long paragraphs with a `↩` at the end of each wrapped row, re-wrapping as the window resizes; ⌘D shows the diff with both sides wrapped and unchanged lines level, including after resizing the window and after F7; ⌘D back and forth keeps the cursor's line where it was on screen.
32. With the installed app, open two folders, one with the diff pane on and the cursor moved down, move and resize both windows, and quit with ⌘Q. Start Codey from the Dock: both windows come back where they were, each with its file at the cursor's line, the first still as a diff, and no Open panel. Quit, then `codey <one of the folders>` from a terminal: both come back and that folder's window is in front, not opened twice. Close both windows with ⌘W, start Codey again: the Open panel shows.
33. In `codey .`, ⌘T opens the Terminal tab, black, with a prompt in the folder; run `claude`: its screen draws without gaps or stray characters, typing, arrows, Esc, Ctrl+C, Tab and ⌘V reach it; dragging over its output, double-clicking a word and triple-clicking a line select them, ⌘C copies and pasting elsewhere gives the same text (a wrapped line as one); dragging above the top scrolls back while selecting; a two-finger trackpad swipe scrolls back a line at a time, smoothly; the scrollbar shows at the right edge, its thumb shrinking as output builds up, and dragging it or clicking its track scrolls back; in Claude Code's fullscreen mode (`/tui fullscreen`) the wheel and trackpad scroll the conversation, a click in the prompt moves its cursor and Shift-drag selects in codey; and resizing the window or the tree reflows it. Click a changed file in the tree: the Code tab shows it with the keys; ⌘D shows its diff; Ctrl+` returns to Claude as it was. ⌘O from the terminal and Enter shows the file; ⌘O and Esc leaves the terminal with the keys. Typing and scrolling back feel instant. `exit`, then Enter, starts a new shell. Closing the window ends the shell (`ps` shows no leftover).
34. In `codey .` on `main`, the status bar's right end says `main`, set off from the breadcrumb by a thin rule, with a file shown, with the diff pane on, and in the Terminal tab. In the terminal, `git switch -c try-it`: it says `try-it` within a moment; `git checkout --detach`: `detached` and a short hash; `git switch main` brings `main` back. `git worktree add ../codey-wt` and `codey ../codey-wt` says `worktree codey-wt`; in a folder outside git there is nothing there. Scrolling and opening files feel as before.
35. In `codey .`, run `claude` (2.1.295 or later) in the Terminal tab and ask it something that takes a while: a grey dot follows "Terminal" while it works and goes when it finishes (or turns green, if Claude reports done). Ask for something that needs permission, such as a shell command, and switch to the Code tab: the dot turns amber while Claude waits, and goes back to grey once you answer. Quit Claude: no dot is left.
36. In `codey .`, run `claude` in the Terminal tab and ask it to name a file and line in the repository ("where is main defined?"): the path it prints is underlined while ⌘ is held over it, with a hand pointer, and ⌘-click shows the file at that line in the Code tab; ⌘[ goes back. A web address it prints opens in the browser on ⌘-click. A plain click on either still selects. In Claude's fullscreen mode (where it draws paths as plain text), ⌘ over a path it prints underlines it too and ⌘-click opens it in codey, without Claude also acting on the click. `cargo build` with an error: ⌘-click on its `src/x.rs:12:5` opens that line.
37. In a folder with a `run.sh` that starts an app (`open -a TextEdit`), open codey from the Dock (not a terminal) on that folder and press ⌘G: a panel lists `./run.sh` and `./unreal-editor.sh`; Enter starts the app, and the status bar says `Ran ./run.sh` within a moment, though the app is still running. ⌘G, ↓, Enter runs `./unreal-editor.sh` (or says there is none). Press ⌘G in the Terminal tab and Escape: the terminal has the keys again, and nothing was typed into the shell. Make `run.sh` end with `exit 2`: the status bar says it failed with exit 2. In a folder without `run.sh`, ⌘G says so.

## Platforms

- **v1:** macOS (primary)
- **v1.1:** Linux (Wayland/X11) and Windows, pending a check that the pinned GPUI version builds cleanly there

## Decisions

Resolved from the earlier open questions:

- **Detach, as a Mac app.** A window is kept open to watch a folder change, so codey runs as one app with many windows and `codey PATH` returns at once. There is no blocking mode (`--wait`): `git difftool` / `$EDITOR` use was given up. Exit codes still mean what they did, since everything is checked before the handoff.
- **`--lang` is in v1.** stdin was too, until a file came to open in its repository's tree: stdin has no directory to show, and keeping it would have meant a window without a tree just for it.
- **One kind of window.** `codey FILE` opens directory mode at the file's repository, so every feature (the changed list, F7 into the next file) has a tree to work with and there is no single-file view to keep in step.
- **Jump to line is in v1** as `--line N` / `+N`, plus the guarded `path:N` shorthand.
- **Watch the directory, not the file.** An editor's save often writes a new file and renames it over the old one, which a watch on the file itself would lose. One recursive FSEvents watch on the directory covers that, new and deleted files, and the tree, for the cost of filtering out what isn't listed.
- **Hand off through Launch Services, not our own IPC.** macOS already routes a bundled app's launches to the running copy, and `application:openURLs:` (GPUI's `on_open_urls`) delivers them; a custom `codey://` URL carries `--line`, `--diff` and `--lang`, which a file URL can't. A binary outside a bundle runs its own window so that `cargo run` tests the code just built, not the installed app.

## Future

- The app: recent folders in the Dock menu.
- Watching: keep lines by content rather than by number when lines are added above the view.
- Diff pane: choosing the base (`--diff <rev>`, staged only); deleted files.
- Symbols: the breadcrumb in the diff pane; the cursor on the definition's name rather than its line's start; ranking go to definition's list by kind (a `.cpp` definition before its header declaration).
