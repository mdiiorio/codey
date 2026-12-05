//! Language detection. No GPUI dependency.
//!
//! Language ids are the names gpui-component's highlighter registry uses
//! (e.g. `"rust"`, `"cpp"`). `None` means plain text.

use std::path::Path;

/// One supported language.
pub struct Lang {
    /// Highlighter id, also accepted by `--lang`.
    pub id: &'static str,
    /// Human-readable name for the status bar.
    pub display: &'static str,
    /// File extensions, lowercase, without the dot.
    pub extensions: &'static [&'static str],
    /// Exact file names.
    pub filenames: &'static [&'static str],
    /// Shebang interpreters (basename, version suffix stripped).
    pub interpreters: &'static [&'static str],
}

/// The single language table. Adding a language is one line here plus the
/// matching `tree-sitter-<lang>` feature in Cargo.toml.
#[rustfmt::skip]
pub const LANGUAGES: &[Lang] = &[
    Lang { id: "rust",       display: "Rust",       extensions: &["rs"],                                   filenames: &[],                    interpreters: &[] },
    Lang { id: "swift",      display: "Swift",      extensions: &["swift"],                                filenames: &[],                    interpreters: &[] },
    Lang { id: "c",          display: "C",          extensions: &["c", "h"],                               filenames: &[],                    interpreters: &[] },
    Lang { id: "cpp",        display: "C++",        extensions: &["cc", "cpp", "cxx", "hpp", "hh", "hxx"], filenames: &[],                    interpreters: &[] },
    Lang { id: "python",     display: "Python",     extensions: &["py"],                                   filenames: &[],                    interpreters: &["python"] },
    Lang { id: "javascript", display: "JavaScript", extensions: &["js", "mjs", "cjs", "jsx"],              filenames: &[],                    interpreters: &["node"] },
    Lang { id: "typescript", display: "TypeScript", extensions: &["ts"],                                   filenames: &[],                    interpreters: &[] },
    Lang { id: "tsx",        display: "TSX",        extensions: &["tsx"],                                  filenames: &[],                    interpreters: &[] },
    Lang { id: "go",         display: "Go",         extensions: &["go"],                                   filenames: &[],                    interpreters: &[] },
    Lang { id: "json",       display: "JSON",       extensions: &["json"],                                 filenames: &[],                    interpreters: &[] },
    Lang { id: "toml",       display: "TOML",       extensions: &["toml"],                                 filenames: &["Cargo.lock"],        interpreters: &[] },
    Lang { id: "yaml",       display: "YAML",       extensions: &["yaml", "yml"],                          filenames: &[],                    interpreters: &[] },
    Lang { id: "markdown",   display: "Markdown",   extensions: &["md", "markdown"],                       filenames: &[],                    interpreters: &[] },
    Lang { id: "bash",       display: "Bash",       extensions: &["sh", "bash", "zsh"],                    filenames: &[".bashrc", ".zshrc"], interpreters: &["bash", "sh", "zsh"] },
    Lang { id: "html",       display: "HTML",       extensions: &["html", "htm"],                          filenames: &[],                    interpreters: &[] },
    Lang { id: "css",        display: "CSS",        extensions: &["css"],                                  filenames: &[],                    interpreters: &[] },
    Lang { id: "make",       display: "Makefile",   extensions: &["mk"],                                   filenames: &["Makefile", "makefile", "GNUmakefile"], interpreters: &[] },
    Lang { id: "cmake",      display: "CMake",      extensions: &["cmake"],                                filenames: &["CMakeLists.txt"],    interpreters: &[] },
    Lang { id: "ruby",       display: "Ruby",       extensions: &["rb"],                                   filenames: &[],                    interpreters: &["ruby"] },
];

/// `--lang` value meaning "no highlighting".
pub const PLAIN: &str = "plain";

/// Above either limit, highlighting is turned off to keep launch fast.
pub const HIGHLIGHT_MAX_BYTES: usize = 10 * 1024 * 1024;
pub const HIGHLIGHT_MAX_LINES: usize = 500_000;

/// Whether content this big should be shown without highlighting.
/// Whether text in language `id` is soft wrapped: prose, where lines are
/// paragraphs. `None` (plain text, or a file over the highlighting cutoff) isn't.
pub fn soft_wraps(id: Option<&str>) -> bool {
    id == Some("markdown")
}

pub fn too_large_to_highlight(bytes: usize, lines: usize) -> bool {
    bytes > HIGHLIGHT_MAX_BYTES || lines > HIGHLIGHT_MAX_LINES
}

pub fn by_id(id: &str) -> Option<&'static Lang> {
    LANGUAGES.iter().find(|l| l.id == id)
}

/// Display name for a detected language id; `None` is plain text.
pub fn display_name(id: Option<&str>) -> &'static str {
    id.and_then(by_id).map_or("Plain Text", |l| l.display)
}

/// Every value `--lang` accepts.
pub fn lang_names() -> Vec<&'static str> {
    let mut names: Vec<_> = LANGUAGES.iter().map(|l| l.id).collect();
    names.push(PLAIN);
    names
}

/// Validate a `--lang` value. `Ok(None)` means plain text.
pub fn parse_lang(value: &str) -> Result<Option<&'static str>, String> {
    let v = value.to_ascii_lowercase();
    if v == PLAIN {
        return Ok(None);
    }
    by_id(&v)
        .map(|l| Some(l.id))
        .ok_or_else(|| format!("unknown language '{value}'; valid values: {}", lang_names().join(", ")))
}

/// Detect the language. Order: override, exact filename, extension, shebang.
///
/// `override_lang` is `Some(None)` for `--lang plain`, `None` when not given.
/// `path` is `None` for stdin.
pub fn detect(
    path: Option<&Path>,
    first_line: &str,
    override_lang: Option<Option<&'static str>>,
) -> Option<&'static str> {
    if let Some(forced) = override_lang {
        return forced;
    }
    if let Some(path) = path {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if let Some(l) = LANGUAGES.iter().find(|l| l.filenames.contains(&name)) {
                return Some(l.id);
            }
        }
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            let ext = ext.to_ascii_lowercase();
            if let Some(l) = LANGUAGES.iter().find(|l| l.extensions.contains(&ext.as_str())) {
                return Some(l.id);
            }
        }
    }
    let interp = shebang_interpreter(first_line)?;
    LANGUAGES
        .iter()
        .find(|l| l.interpreters.contains(&interp.as_str()))
        .map(|l| l.id)
}

/// Extract the interpreter from a shebang line: basename, with a trailing
/// version stripped (`python3.12` → `python`). Handles `/usr/bin/env`,
/// including `env -S`, env flags and `VAR=value` assignments.
pub fn shebang_interpreter(first_line: &str) -> Option<String> {
    let rest = first_line.strip_prefix("#!")?;
    let mut words = rest.split_whitespace();
    let mut prog = basename(words.next()?);
    if prog == "env" {
        prog = words
            .find(|w| !w.starts_with('-') && !w.contains('='))
            .map(basename)?;
    }
    let trimmed = prog.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn basename(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_path(p: &str) -> Option<&'static str> {
        detect(Some(Path::new(p)), "", None)
    }

    #[test]
    fn every_extension_maps_to_its_language() {
        for lang in LANGUAGES {
            for ext in lang.extensions {
                assert_eq!(by_path(&format!("dir/file.{ext}")), Some(lang.id), "ext {ext}");
            }
        }
    }

    #[test]
    fn extensions_match_case_insensitively() {
        assert_eq!(by_path("MAIN.RS"), Some("rust"));
        assert_eq!(by_path("Index.Html"), Some("html"));
    }

    #[test]
    fn exact_filenames() {
        assert_eq!(by_path("Makefile"), Some("make"));
        assert_eq!(by_path("a/b/CMakeLists.txt"), Some("cmake"));
        assert_eq!(by_path("/home/me/.bashrc"), Some("bash"));
        assert_eq!(by_path(".zshrc"), Some("bash"));
        assert_eq!(by_path("Cargo.lock"), Some("toml"));
    }

    #[test]
    fn filename_beats_extension() {
        // A file named exactly like a known filename wins even if its
        // extension is also mapped.
        assert_eq!(by_path("CMakeLists.txt"), Some("cmake"));
        assert_eq!(by_path("Cargo.lock"), Some("toml"));
    }

    #[test]
    fn shebangs() {
        let cases = [
            ("#!/usr/bin/python", Some("python")),
            ("#!/usr/bin/env python3", Some("python")),
            ("#!/usr/bin/env python3.12", Some("python")),
            ("#!/usr/bin/env -S python3 -u", Some("python")),
            ("#!/usr/bin/env -i FOO=1 node", Some("javascript")),
            ("#!/bin/bash", Some("bash")),
            ("#!/bin/sh -e", Some("bash")),
            ("#! /bin/zsh", Some("bash")),
            ("#!/usr/bin/env ruby", Some("ruby")),
            ("#!/usr/bin/env perl", None),
            ("# not a shebang", None),
        ];
        for (line, want) in cases {
            assert_eq!(detect(Some(Path::new("script")), line, None), want, "{line}");
        }
    }

    #[test]
    fn extension_beats_shebang() {
        assert_eq!(detect(Some(Path::new("x.rs")), "#!/bin/bash", None), Some("rust"));
    }

    #[test]
    fn stdin_uses_only_shebang() {
        assert_eq!(detect(None, "#!/usr/bin/env python3", None), Some("python"));
        assert_eq!(detect(None, "fn main() {}", None), None);
    }

    #[test]
    fn override_beats_everything() {
        assert_eq!(detect(Some(Path::new("Makefile")), "#!/bin/sh", Some(Some("rust"))), Some("rust"));
        assert_eq!(detect(Some(Path::new("main.rs")), "", Some(None)), None);
    }

    #[test]
    fn unknown_is_plain() {
        assert_eq!(by_path("notes.xyz"), None);
        assert_eq!(by_path("README"), None);
        assert_eq!(display_name(None), "Plain Text");
    }

    #[test]
    fn large_file_cutoff() {
        assert!(!too_large_to_highlight(HIGHLIGHT_MAX_BYTES, HIGHLIGHT_MAX_LINES));
        assert!(too_large_to_highlight(HIGHLIGHT_MAX_BYTES + 1, 10));
        assert!(too_large_to_highlight(100, HIGHLIGHT_MAX_LINES + 1));
    }

    #[test]
    fn parse_lang_values() {
        assert_eq!(parse_lang("rust"), Ok(Some("rust")));
        assert_eq!(parse_lang("Python"), Ok(Some("python")));
        assert_eq!(parse_lang("plain"), Ok(None));
        let err = parse_lang("cobol").unwrap_err();
        assert!(err.contains("cobol") && err.contains("rust") && err.contains("plain"));
    }
}
