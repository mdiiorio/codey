//! The symbols of every listed file, for Go to Symbol in Repository (⇧⌘R)
//! and go to definition. No GPUI dependency.
//!
//! An [`Index`] is a snapshot: [`Index::refresh`] makes a new one from the
//! listed files, parsing only the files whose size or modification time
//! changed since the old one, on several threads.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use crate::file;
use crate::fuzzy::{self, Match};
use crate::language;
use crate::symbols::{self, Symbol};

/// Larger files are left out: generated code, mostly, slow to parse and
/// rarely where a definition worth jumping to lives.
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// Most threads parsing at once.
const MAX_THREADS: usize = 8;

/// One file's symbols, with what they were read from.
struct FileSymbols {
    modified: Option<SystemTime>,
    len: u64,
    symbols: Vec<Symbol>,
}

/// A symbol and the file it is in.
#[derive(Debug, Clone, Copy)]
pub struct Hit<'a> {
    /// Relative to the listed directory, with `/` separators.
    pub path: &'a str,
    pub symbol: &'a Symbol,
}

/// The symbols of the listed files.
#[derive(Default, Clone)]
pub struct Index {
    /// The files with symbols, in listing order.
    files: Vec<(String, Arc<FileSymbols>)>,
    /// Each symbol, as (file, symbol) indexes, in listing then file order.
    all: Vec<(u32, u32)>,
}

impl Index {
    /// The index for `files` (relative to `root`), reusing what `self` read
    /// from files that haven't changed since. Files that can't be read, are
    /// too large, or have no symbols are left out.
    pub fn refresh(&self, root: &Path, files: &[String]) -> Index {
        let old: HashMap<&str, &Arc<FileSymbols>> = self.files.iter().map(|(path, f)| (path.as_str(), f)).collect();
        // (position in `files`, language) of each file to parse.
        let mut parse = Vec::new();
        let mut slots: Vec<Option<(String, Arc<FileSymbols>)>> = Vec::with_capacity(files.len());
        for path in files {
            let Some(lang) = symbol_language(path) else {
                slots.push(None);
                continue;
            };
            let Ok(meta) = std::fs::metadata(root.join(path)) else {
                slots.push(None);
                continue;
            };
            let (modified, len) = (meta.modified().ok(), meta.len());
            if !meta.is_file() || len > MAX_FILE_BYTES {
                slots.push(None);
                continue;
            }
            match old.get(path.as_str()) {
                Some(f) if f.modified == modified && modified.is_some() && f.len == len => {
                    slots.push(Some((path.clone(), Arc::clone(f))));
                }
                _ => {
                    parse.push((slots.len(), lang, modified, len));
                    slots.push(None);
                }
            }
        }

        let parsed = parallel(&parse, |&(i, lang, modified, len)| {
            let symbols = read_symbols(&root.join(&files[i]), lang)?;
            Some((i, FileSymbols { modified, len, symbols }))
        });
        for (i, found) in parsed {
            slots[i] = Some((files[i].clone(), Arc::new(found)));
        }

        let files: Vec<(String, Arc<FileSymbols>)> =
            slots.into_iter().flatten().filter(|(_, f)| !f.symbols.is_empty()).collect();
        let all = files
            .iter()
            .enumerate()
            .flat_map(|(f, (_, found))| (0..found.symbols.len()).map(move |s| (f as u32, s as u32)))
            .collect();
        Index { files, all }
    }

    /// How many symbols there are.
    pub fn len(&self) -> usize {
        self.all.len()
    }

    /// How many files have symbols.
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// The `i`th symbol, `i < len()`.
    pub fn hit(&self, i: usize) -> Hit<'_> {
        let (f, s) = self.all[i];
        let (path, found) = &self.files[f as usize];
        Hit { path, symbol: &found.symbols[s as usize] }
    }

    /// The symbols whose names match `query`, best first, as `fuzzy` scores
    /// names. `Match::index` is the symbol's index.
    pub fn search(&self, query: &str) -> Vec<Match> {
        let names: Vec<&str> = (0..self.all.len()).map(|i| self.hit(i).symbol.name.as_str()).collect();
        fuzzy::search_names(&names, query)
    }

    /// The symbols named exactly `name`, in listing order.
    pub fn named(&self, name: &str) -> Vec<usize> {
        (0..self.all.len()).filter(|&i| self.hit(i).symbol.name == name).collect()
    }
}

/// The language to read `path`'s symbols as, by its name alone.
fn symbol_language(path: &str) -> Option<&'static str> {
    let id = language::detect(Some(Path::new(path)), "", None)?;
    let id = symbols::language_for(id, path);
    symbols::supported(id).then_some(id)
}

fn read_symbols(path: &Path, lang: &str) -> Option<Vec<Symbol>> {
    let bytes = std::fs::read(path).ok()?;
    let (text, _) = file::decode(bytes).ok()?;
    symbols::extract(lang, &text)
}

/// `work` run over `items` on up to `MAX_THREADS` threads, keeping the
/// results that aren't `None`, in no particular order.
pub(crate) fn parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> Option<R> + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(MAX_THREADS).min(items.len());
    if threads <= 1 {
        return items.iter().filter_map(&work).collect();
    }
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut out = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break };
                        out.extend(work(item));
                    }
                    out
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    })
}

/// The byte range of the identifier around byte `at` of `line`: letters,
/// digits and `_`.
/// `at` may be just past its end, as a cursor after a word is.
pub fn identifier_at(line: &str, at: usize) -> Option<Range<usize>> {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    let at = at.min(line.len());
    if !line.is_char_boundary(at) {
        return None;
    }
    let start = line[..at].char_indices().rev().take_while(|&(_, c)| is_ident(c)).last().map_or(at, |(i, _)| i);
    let end = line[at..].char_indices().find(|&(_, c)| !is_ident(c)).map_or(line.len(), |(i, _)| at + i);
    let word = &line[start..end];
    // A number isn't a name.
    (!word.is_empty() && !word.starts_with(|c: char| c.is_ascii_digit())).then_some(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, path: &str, text: &str) {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn names(index: &Index) -> Vec<String> {
        (0..index.len()).map(|i| format!("{}:{}", index.hit(i).path, index.hit(i).symbol.name)).collect()
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("codey-index-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn indexes_listed_files_with_symbols() {
        let dir = temp_dir("list");
        write(&dir, "src/a.rs", "fn alpha() {}\nstruct Beta;\n");
        write(&dir, "include/c.h", "class Gamma { int delta; };\n");
        write(&dir, "notes.txt", "fn not_code() {}\n");
        write(&dir, "data.json", "{}\n");
        write(&dir, "empty.rs", "// nothing\n");
        let files: Vec<String> =
            ["include/c.h", "src/a.rs", "notes.txt", "data.json", "empty.rs", "gone.rs"].map(String::from).to_vec();
        let index = Index::default().refresh(&dir, &files);
        assert_eq!(names(&index), ["include/c.h:Gamma", "include/c.h:delta", "src/a.rs:alpha", "src/a.rs:Beta"]);
        assert_eq!(index.file_count(), 2);
        assert_eq!(index.named("Beta").iter().map(|&i| index.hit(i).symbol.line).collect::<Vec<_>>(), [1]);
        assert!(index.named("Bet").is_empty());
        assert_eq!(index.hit(index.search("gam")[0].index).symbol.name, "Gamma");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refresh_reads_only_changed_files() {
        let dir = temp_dir("refresh");
        write(&dir, "a.rs", "fn one() {}\n");
        write(&dir, "b.rs", "fn two() {}\n");
        let files: Vec<String> = ["a.rs", "b.rs"].map(String::from).to_vec();
        let first = Index::default().refresh(&dir, &files);
        // A different length, so the change shows even within the clock's resolution.
        write(&dir, "b.rs", "fn three() {}\n");
        let second = first.refresh(&dir, &files);
        assert_eq!(names(&second), ["a.rs:one", "b.rs:three"]);
        // The unchanged file's symbols are shared, not read again.
        assert!(Arc::ptr_eq(&first.files[0].1, &second.files[0].1));
        std::fs::remove_file(dir.join("a.rs")).unwrap();
        let third = second.refresh(&dir, &files[1..]);
        assert_eq!(names(&third), ["b.rs:three"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parallel_keeps_every_result() {
        let items: Vec<usize> = (0..1000).collect();
        let mut out = parallel(&items, |&i| (i % 3 != 0).then_some(i * 2));
        out.sort();
        assert_eq!(out, items.iter().filter(|&&i| i % 3 != 0).map(|i| i * 2).collect::<Vec<_>>());
    }

    fn word_at(line: &str, at: usize) -> Option<&str> {
        identifier_at(line, at).map(|range| &line[range])
    }

    #[test]
    fn identifier_under_the_cursor() {
        let line = "    let total = self.sum_of(items[0]) + 42;";
        assert_eq!(word_at(line, 10), Some("total")); // start
        assert_eq!(word_at(line, 12), Some("total")); // middle
        assert_eq!(word_at(line, 13), Some("total")); // just past the end
        assert_eq!(word_at(line, 22), Some("sum_of"));
        assert_eq!(word_at(line, 40), None); // 42
        assert_eq!(word_at(line, 2), None); // indentation
        assert_eq!(word_at("Größe = 1", 4), Some("Größe"));
        assert_eq!(word_at("Größe", 3), None); // inside `ö`
        assert_eq!(word_at("", 0), None);
    }

    /// `cargo test --release large_repository -- --ignored --nocapture`, with
    /// `CODEY_INDEX_DIR` set to a repository to time.
    #[test]
    #[ignore]
    fn large_repository() {
        let Ok(dir) = std::env::var("CODEY_INDEX_DIR") else { return };
        let dir = Path::new(&dir);
        let listing = crate::dir::list(dir).unwrap();
        let files = crate::dir::file_paths(&listing.nodes);
        let start = std::time::Instant::now();
        let index = Index::default().refresh(dir, &files);
        let built = start.elapsed();
        let start = std::time::Instant::now();
        let again = index.refresh(dir, &files);
        let refreshed = start.elapsed();
        let start = std::time::Instant::now();
        let found = again.search("tick");
        let searched = start.elapsed();
        eprintln!(
            "{} files listed, {} with symbols, {} symbols: built in {built:?}, refreshed in {refreshed:?}, \
             searched in {searched:?} ({} matches)",
            files.len(),
            index.file_count(),
            index.len(),
            found.len()
        );
    }
}
