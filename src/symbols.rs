//! The symbols of a file (functions, types, headings) for the symbol picker
//! (⌘R). No GPUI dependency.
//!
//! The text is parsed with the language's tree-sitter grammar and searched
//! with the `tags.scm` query that ships with the grammar (the one GitHub's code
//! navigation uses), plus a few patterns of our own where it misses things
//! (Rust `impl` blocks, TypeScript enums, Bash functions, Markdown headings).
//! Only the `@definition.*` captures are used; the `@reference.*` patterns are
//! turned off.

use std::collections::HashMap;
use std::ops::{Range, RangeInclusive};
use std::sync::{Arc, Mutex, OnceLock};

use tree_sitter::{Language, Node, Parser, Query, QueryCursor, StreamingIterator};

/// What a symbol is, as shown in the picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Function,
    Method,
    Class,
    Struct,
    Enum,
    Union,
    Interface,
    Trait,
    /// A Rust `impl` block.
    Impl,
    /// A Swift `extension`.
    Extension,
    Module,
    /// A C++ namespace.
    Namespace,
    Macro,
    Type,
    Constant,
    Property,
    /// A C or C++ struct or class member variable.
    Field,
    /// A Markdown heading of this level (1 to 6).
    Heading(u8),
}

impl Kind {
    /// The short label shown before the name.
    pub fn tag(self) -> &'static str {
        match self {
            Kind::Function => "fn",
            Kind::Method => "method",
            Kind::Class => "class",
            Kind::Struct => "struct",
            Kind::Enum => "enum",
            Kind::Union => "union",
            Kind::Interface => "interface",
            Kind::Trait => "trait",
            Kind::Impl => "impl",
            Kind::Extension => "extension",
            Kind::Module => "module",
            Kind::Namespace => "namespace",
            Kind::Macro => "macro",
            Kind::Type => "type",
            Kind::Constant => "const",
            Kind::Property => "property",
            Kind::Field => "field",
            Kind::Heading(level) => ["h1", "h2", "h3", "h4", "h5", "h6"][usize::from(level.clamp(1, 6)) - 1],
        }
    }

    fn is_function(self) -> bool {
        matches!(self, Kind::Function | Kind::Method)
    }

    /// A function directly inside one of these is a method.
    fn holds_methods(self) -> bool {
        matches!(self, Kind::Class | Kind::Struct | Kind::Enum | Kind::Union | Kind::Interface | Kind::Trait | Kind::Impl | Kind::Extension)
    }
}

/// One symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub kind: Kind,
    /// 0-based line of the name.
    pub line: u32,
    /// The symbols it is inside, outermost first, joined with ` › `
    /// (`impl Viewer`, `Outer › Inner`); empty at the top level.
    pub scope: String,
    /// The 0-based lines it covers, its body included (a Markdown heading's
    /// section, up to the next heading of its level or above).
    pub lines: RangeInclusive<u32>,
}

impl Symbol {
    /// How it reads in a breadcrumb or a scope: `impl Viewer`, `open_file`.
    pub fn label(&self) -> String {
        match self.kind {
            Kind::Impl => format!("impl {}", self.name),
            Kind::Extension => format!("extension {}", self.name),
            _ => self.name.clone(),
        }
    }

    /// Its scope and label: `impl Viewer › open_file`.
    pub fn path(&self) -> String {
        if self.scope.is_empty() { self.label() } else { format!("{}{SCOPE_SEPARATOR}{}", self.scope, self.label()) }
    }
}

/// The innermost symbol covering 0-based `line`, for the breadcrumb: the one
/// with the fewest lines, the later one on a tie. `symbols` are as `extract`
/// returns them.
pub fn at_line(symbols: &[Symbol], line: u32) -> Option<&Symbol> {
    symbols
        .iter()
        .filter(|s| s.lines.contains(&line))
        .min_by_key(|s| (s.lines.end() - s.lines.start(), std::cmp::Reverse(*s.lines.start())))
}

/// Separates the levels of a symbol's scope.
pub const SCOPE_SEPARATOR: &str = " › ";

/// Rust: `impl` blocks (a reference in the tags query), trait methods without
/// a body, constants and statics.
const RUST_EXTRA: &str = r#"
(impl_item type: (_) @name) @definition.impl
(function_signature_item name: (identifier) @name) @definition.method
(const_item name: (identifier) @name) @definition.constant
(static_item name: (identifier) @name) @definition.constant
"#;

/// Swift: an extension's name is a type, not the identifier the tags query
/// looks for.
const SWIFT_EXTRA: &str = r#"
(class_declaration name: (user_type) @name) @definition.class
"#;

/// C and C++ member variables, which the tags queries leave out. Only plain,
/// pointer, reference and array declarators: Unreal's `UPROPERTY(Transient)`
/// parses as a field named `Transient` with a parenthesized declarator.
const C_FIELDS: &str = r#"
(field_declaration declarator: (field_identifier) @name) @definition.field
(field_declaration declarator: (pointer_declarator declarator: (field_identifier) @name)) @definition.field
(field_declaration declarator: (pointer_declarator declarator: (pointer_declarator declarator: (field_identifier) @name))) @definition.field
(field_declaration declarator: (array_declarator declarator: (field_identifier) @name)) @definition.field
"#;

/// C++ adds reference members (`int& Ref;`), which C's grammar doesn't have.
const CPP_REFERENCE_FIELDS: &str = r#"
(field_declaration declarator: (reference_declarator (field_identifier) @name)) @definition.field
"#;

/// C++: namespaces, so the functions in them get a scope.
const CPP_EXTRA: &str = r#"
(namespace_definition name: (_) @name) @definition.namespace
"#;

/// TypeScript adds to JavaScript's query (upstream uses the two together);
/// neither has enums or type aliases.
const TYPESCRIPT_EXTRA: &str = r#"
(enum_declaration name: (identifier) @name) @definition.enum
(type_alias_declaration name: (type_identifier) @name) @definition.type
"#;

/// tree-sitter-bash ships no tags query.
const BASH: &str = r#"
(function_definition name: (word) @name) @definition.function
"#;

/// Markdown headings. Their scope comes from the levels of the headings
/// above them (see `extract`), not from tree-sitter-md's sections, which nest
/// a setext heading under the heading before it whatever its level.
const MARKDOWN: &str = r#"
(atx_heading heading_content: (_) @name) @definition.heading
(setext_heading heading_content: (_) @name) @definition.heading
"#;

/// The grammar and query sources for a highlighter language id (see
/// `language::LANGUAGES`), keyed by a `'static` copy of the id.
fn grammar(id: &str) -> Option<(&'static str, Language, Vec<&'static str>)> {
    let (key, language, sources): (&'static str, Language, Vec<&'static str>) = match id {
        "rust" => ("rust", tree_sitter_rust::LANGUAGE.into(), vec![tree_sitter_rust::TAGS_QUERY, RUST_EXTRA]),
        "swift" => ("swift", tree_sitter_swift::LANGUAGE.into(), vec![tree_sitter_swift::TAGS_QUERY, SWIFT_EXTRA]),
        "c" => ("c", tree_sitter_c::LANGUAGE.into(), vec![tree_sitter_c::TAGS_QUERY, C_FIELDS]),
        "cpp" => ("cpp", tree_sitter_cpp::LANGUAGE.into(), vec![tree_sitter_cpp::TAGS_QUERY, C_FIELDS, CPP_REFERENCE_FIELDS, CPP_EXTRA]),
        "python" => ("python", tree_sitter_python::LANGUAGE.into(), vec![tree_sitter_python::TAGS_QUERY]),
        "javascript" => ("javascript", tree_sitter_javascript::LANGUAGE.into(), vec![tree_sitter_javascript::TAGS_QUERY]),
        "typescript" => (
            "typescript",
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            vec![tree_sitter_javascript::TAGS_QUERY, tree_sitter_typescript::TAGS_QUERY, TYPESCRIPT_EXTRA],
        ),
        "tsx" => (
            "tsx",
            tree_sitter_typescript::LANGUAGE_TSX.into(),
            vec![tree_sitter_javascript::TAGS_QUERY, tree_sitter_typescript::TAGS_QUERY, TYPESCRIPT_EXTRA],
        ),
        "go" => ("go", tree_sitter_go::LANGUAGE.into(), vec![tree_sitter_go::TAGS_QUERY]),
        "bash" => ("bash", tree_sitter_bash::LANGUAGE.into(), vec![BASH]),
        "markdown" => ("markdown", tree_sitter_md::LANGUAGE.into(), vec![MARKDOWN]),
        _ => return None,
    };
    Some((key, language, sources))
}

/// The language to read `path`'s symbols as, given its highlighter language
/// `id`. A `.h` file is highlighted as C, but C++ headers are common and
/// C++'s grammar parses C too, while C's grammar loses C++ classes. So a
/// header's symbols are read as C++.
pub fn language_for(id: &'static str, path: &str) -> &'static str {
    let header = path.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("h"));
    if id == "c" && header { "cpp" } else { id }
}

/// Whether `id` has symbols.
pub fn supported(id: &str) -> bool {
    grammar(id).is_some()
}

struct Compiled {
    language: Language,
    query: Query,
}

/// The compiled query for `id`, made on first use. `None` if the language has
/// no symbols, or (a bug, caught by the tests) its query doesn't compile.
fn compiled(id: &str) -> Option<Arc<Compiled>> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, Option<Arc<Compiled>>>>> = OnceLock::new();
    let (key, language, sources) = grammar(id)?;
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    cache
        .entry(key)
        .or_insert_with(|| {
            let source = sources.join("\n");
            let mut query = match Query::new(&language, &source) {
                Ok(query) => query,
                Err(err) => {
                    eprintln!("codey: the {key} symbols query doesn't compile: {err}");
                    return None;
                }
            };
            // Only definitions are listed: skip matching the references.
            for i in 0..query.pattern_count() {
                let text = &source[query.start_byte_for_pattern(i)..query.end_byte_for_pattern(i)];
                if !text.contains("@definition.") {
                    query.disable_pattern(i);
                }
            }
            Some(Arc::new(Compiled { language, query }))
        })
        .clone()
}

/// A definition as matched, before nesting is worked out.
struct Found {
    name: String,
    kind: Kind,
    line: u32,
    /// Where the name starts: two patterns matching one name are one symbol.
    name_start: usize,
    /// The definition's bytes, for nesting.
    range: Range<usize>,
    /// The lines the symbol covers.
    lines: RangeInclusive<u32>,
    pattern: usize,
    /// A qualifier written in the code (`Foo::bar` in C++).
    qualifier: Option<String>,
}

/// The symbols of `text` in language `id`, in the order they appear. `None`
/// if the language has no symbols.
pub fn extract(id: &str, text: &str) -> Option<Vec<Symbol>> {
    let compiled = compiled(id)?;
    let mut parser = Parser::new();
    parser.set_language(&compiled.language).ok()?;
    let tree = parser.parse(text, None)?;
    let query = &compiled.query;
    let names = query.capture_names();
    let name_ix = query.capture_index_for_name("name");
    let qualifier_ix = query.capture_index_for_name("local.scope");
    let bytes = text.as_bytes();
    let c_family = matches!(id, "c" | "cpp");

    let mut found: Vec<Found> = Vec::new();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), bytes);
    while let Some(m) = matches.next() {
        let mut def = None;
        let mut name = None;
        let mut qualifier = None;
        for capture in m.captures {
            let ix = Some(capture.index);
            if ix == name_ix {
                name = Some(capture.node);
            } else if ix == qualifier_ix {
                qualifier = Some(node_text(capture.node, text).to_string());
            } else if let Some(what) = names[capture.index as usize].strip_prefix("definition.") {
                def = Some((capture.node, what));
            }
        }
        let (Some((node, what)), Some(name_node)) = (def, name) else { continue };
        // `class Foo;` only says Foo exists.
        if matches!(node.kind(), "class_specifier" | "struct_specifier") && node.child_by_field_name("body").is_none() {
            continue;
        }
        let kind = kind(what, node, name_node, text);
        let name = match kind {
            Kind::Impl => impl_name(node, text),
            _ => first_line(node_text(name_node, text)),
        };
        if name.is_empty() || (c_family && kind.is_function() && macro_like(&name)) {
            continue;
        }
        // A macro read as a field's type (`UPROPERTY(...) Foo` without a
        // separating semicolon).
        if kind == Kind::Field && node.child_by_field_name("type").is_some_and(|t| macro_like(node_text(t, text))) {
            continue;
        }
        found.push(Found {
            name,
            kind,
            line: name_node.start_position().row as u32,
            name_start: name_node.start_byte(),
            range: node.byte_range(),
            lines: extent(node, name_node, kind),
            pattern: m.pattern_index,
            qualifier,
        });
    }

    // One name matched by several patterns is one symbol: keep the tightest
    // definition (Swift's method pattern captures the whole class), then the
    // first pattern (Rust's method pattern comes before its function one).
    found.sort_by_key(|f| (f.name_start, f.range.len(), f.pattern));
    found.dedup_by_key(|f| f.name_start);
    // Outer definitions before the ones inside them.
    found.sort_by_key(|f| (f.range.start, std::cmp::Reverse(f.range.end), f.name_start));

    let mut symbols = Vec::with_capacity(found.len());
    // The definitions enclosing the current one: (end, index into `found`).
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut keep = vec![true; found.len()];
    // Markdown: the headings above the current one with a lower level.
    let mut headings: Vec<(u8, String)> = Vec::new();
    for i in 0..found.len() {
        let range = found[i].range.clone();
        while open.last().is_some_and(|&(end, _)| end <= range.start) {
            open.pop();
        }
        // One with the same range and kind is a sibling (`int A, B;` is one
        // declaration); Swift's protocol methods have their protocol's range.
        let same = |j: usize| found[j].range == range && found[j].kind == found[i].kind;
        let ancestors: Vec<usize> = open.iter().map(|&(_, j)| j).filter(|&j| keep[j] && !same(j)).collect();
        let mut kind = found[i].kind;
        if kind == Kind::Function && ancestors.last().is_some_and(|&j| found[j].kind.holds_methods()) {
            kind = Kind::Method;
        }
        // Locals: a variable inside a function isn't worth listing.
        if matches!(kind, Kind::Constant | Kind::Property) && ancestors.iter().any(|&j| found[j].kind.is_function()) {
            keep[i] = false;
            continue;
        }
        let mut scope: Vec<String> = ancestors.iter().map(|&j| scope_label(&found[j])).collect();
        if let Kind::Heading(level) = kind {
            while headings.last().is_some_and(|&(l, _)| l >= level) {
                headings.pop();
            }
            scope = headings.iter().map(|(_, name)| name.clone()).collect();
            headings.push((level, found[i].name.clone()));
        }
        if scope.is_empty() {
            scope.extend(found[i].qualifier.clone());
        }
        found[i].kind = kind;
        let f = &found[i];
        let symbol = Symbol { name: f.name.clone(), kind, line: f.line, scope: scope.join(SCOPE_SEPARATOR), lines: f.lines.clone() };
        symbols.push((f.name_start, symbol));
        open.push((range.end, i));
    }
    symbols.sort_by_key(|(start, _)| *start);
    let mut symbols: Vec<Symbol> = symbols.into_iter().map(|(_, s)| s).collect();
    // A heading's section runs to the next heading of its level or above.
    let last_line = text.lines().count().saturating_sub(1) as u32;
    for i in 0..symbols.len() {
        if let Kind::Heading(level) = symbols[i].kind {
            let end = symbols[i + 1..]
                .iter()
                .find(|s| matches!(s.kind, Kind::Heading(l) if l <= level))
                .map_or(last_line, |next| next.line.saturating_sub(1));
            symbols[i].lines = symbols[i].line..=end.max(symbols[i].line);
        }
    }
    Some(symbols)
}

/// The lines a definition covers. Usually its node's, but C and C++ capture a
/// function's declarator (`area(int x)`), not the definition with its body,
/// and Swift's class and protocol patterns capture the whole type for each
/// member.
fn extent(def: Node, name: Node, kind: Kind) -> RangeInclusive<u32> {
    let mut node = def;
    if def.kind() == "function_declarator" {
        let mut up = def;
        while let Some(parent) = up.parent() {
            up = parent;
            if matches!(up.kind(), "function_definition" | "declaration" | "field_declaration") {
                node = up;
                break;
            }
            if !up.kind().ends_with("declarator") {
                break;
            }
        }
    } else if matches!(def.kind(), "class_declaration" | "protocol_declaration") && !kind.holds_methods() {
        let mut up = name;
        while let Some(parent) = up.parent() {
            up = parent;
            if up.kind().ends_with("_declaration") {
                node = up;
                break;
            }
        }
    }
    node.start_position().row as u32..=node.end_position().row as u32
}

/// A C or C++ "function" that is really a macro invocation the grammar
/// can't tell from a declaration, such as Unreal's `UPROPERTY()`,
/// `GENERATED_BODY()` and `DECLARE_DELEGATE_OneParam(...)`: by convention
/// macros are upper case, so a name in capitals, or starting with a word in
/// capitals and an underscore. A real function named that way (`IO()`) is
/// left out too.
fn macro_like(name: &str) -> bool {
    let caps =
        |s: &str| s.chars().any(|c| c.is_ascii_uppercase()) && s.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    caps(name) || name.split_once('_').is_some_and(|(first, _)| first.len() >= 2 && caps(first))
}

/// How a symbol appears in the scope of the ones inside it.
fn scope_label(found: &Found) -> String {
    match found.kind {
        Kind::Impl => format!("impl {}", found.name),
        Kind::Extension => format!("extension {}", found.name),
        _ => found.name.clone(),
    }
}

/// The kind for a `@definition.<what>` capture on `node`, made more precise
/// where the query lumps things together (Rust's structs and enums are all
/// "class").
fn kind(what: &str, node: Node, name: Node, text: &str) -> Kind {
    match what {
        "function" => Kind::Function,
        "method" => Kind::Method,
        "class" => match node.kind() {
            "struct_item" | "struct_specifier" => Kind::Struct,
            "enum_item" | "enum_specifier" => Kind::Enum,
            "union_item" | "declaration" | "union_specifier" => Kind::Union,
            "type_item" => Kind::Type,
            // Swift: `class`, `struct`, `enum`, `actor` and `extension` are
            // all class declarations.
            "class_declaration" => match node.child_by_field_name("declaration_kind").map(|k| node_text(k, text)) {
                Some("struct") => Kind::Struct,
                Some("enum") => Kind::Enum,
                Some("extension") => Kind::Extension,
                _ => Kind::Class,
            },
            _ => Kind::Class,
        },
        "interface" => {
            if node.kind() == "trait_item" {
                Kind::Trait
            } else {
                Kind::Interface
            }
        }
        "module" => Kind::Module,
        "macro" => Kind::Macro,
        "type" => match node.kind() {
            "enum_specifier" => Kind::Enum,
            // Go
            "type_spec" => match node.child_by_field_name("type").map(|t| t.kind()) {
                Some("struct_type") => Kind::Struct,
                Some("interface_type") => Kind::Interface,
                _ => Kind::Type,
            },
            _ => Kind::Type,
        },
        "enum" => Kind::Enum,
        "constant" => Kind::Constant,
        "field" => Kind::Field,
        "property" => Kind::Property,
        "impl" => Kind::Impl,
        "namespace" => Kind::Namespace,
        "heading" => Kind::Heading(heading_level(name)),
        _ => Kind::Type,
    }
}

/// A Markdown heading's level, from the heading node holding its text.
fn heading_level(content: Node) -> u8 {
    let Some(heading) = content.parent() else { return 1 };
    let mut cursor = heading.walk();
    for child in heading.children(&mut cursor) {
        let kind = child.kind();
        if let Some(level) = kind.strip_prefix("atx_h").and_then(|rest| rest.strip_suffix("_marker")) {
            return level.parse().unwrap_or(1);
        }
        match kind {
            "setext_h1_underline" => return 1,
            "setext_h2_underline" => return 2,
            _ => {}
        }
    }
    1
}

/// `Viewer`, or `Display for Viewer`.
fn impl_name(node: Node, text: &str) -> String {
    let ty = node.child_by_field_name("type").map_or("", |n| node_text(n, text));
    match node.child_by_field_name("trait") {
        Some(t) => format!("{} for {}", node_text(t, text), ty),
        None => ty.to_string(),
    }
}

fn node_text<'a>(node: Node, text: &'a str) -> &'a str {
    text.get(node.byte_range()).unwrap_or("")
}

/// The first line, trimmed: a name can span lines (a Markdown heading).
fn first_line(s: &str) -> String {
    s.trim().lines().next().unwrap_or("").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::LANGUAGES;

    /// `kind name @line [scope]` for each symbol.
    fn outline(id: &str, text: &str) -> Vec<String> {
        extract(id, text)
            .expect("supported")
            .into_iter()
            .map(|s| {
                let scope = if s.scope.is_empty() { String::new() } else { format!(" [{}]", s.scope) };
                format!("{} {} @{}{}", s.kind.tag(), s.name, s.line, scope)
            })
            .collect()
    }

    #[test]
    fn every_query_compiles() {
        for lang in LANGUAGES {
            if supported(lang.id) {
                assert!(compiled(lang.id).is_some(), "{}", lang.id);
            }
        }
        assert!(extract("toml", "a = 1").is_none());
        assert!(extract("nope", "").is_none());
    }

    #[test]
    fn rust() {
        let src = "\
mod util {}
pub struct Viewer { a: u32 }
enum Mode { A }
trait Show { fn show(&self); }
const MAX: usize = 3;
impl Viewer {
    fn new() -> Self { const LOCAL: u8 = 1; todo!() }
}
impl Show for Viewer {
    fn show(&self) {}
}
fn main() {}
macro_rules! m { () => {} }
";
        assert_eq!(
            outline("rust", src),
            [
                "module util @0",
                "struct Viewer @1",
                "enum Mode @2",
                "trait Show @3",
                "method show @3 [Show]",
                "const MAX @4",
                "impl Viewer @5",
                "method new @6 [impl Viewer]",
                "impl Show for Viewer @8",
                "method show @9 [impl Show for Viewer]",
                "fn main @11",
                "macro m @12",
            ]
        );
    }

    #[test]
    fn python() {
        let src = "\
LIMIT = 3
class Shape:
    def area(self):
        x = 1
        def inner(): pass
def main(): pass
";
        assert_eq!(
            outline("python", src),
            ["const LIMIT @0", "class Shape @1", "method area @2 [Shape]", "fn inner @4 [Shape › area]", "fn main @5"]
        );
    }

    #[test]
    fn typescript() {
        let src = "\
interface Shape { area(): number }
enum Color { Red }
type Id = string;
class Square implements Shape {
  area() { return 1 }
}
function main() {}
const go = () => {};
";
        let found = outline("typescript", src);
        for want in
            ["interface Shape @0", "enum Color @1", "type Id @2", "class Square @3", "method area @4 [Square]", "fn main @6", "fn go @7"]
        {
            assert!(found.iter().any(|f| f == want), "{want} not in {found:#?}");
        }
        assert_eq!(outline("tsx", "function App() { return <div/> }"), ["fn App @0"]);
    }

    #[test]
    fn javascript() {
        let src = "class A {\n  constructor() {}\n  run() {}\n}\nfunction f() {}\n";
        assert_eq!(outline("javascript", src), ["class A @0", "method run @2 [A]", "fn f @4"]);
    }

    #[test]
    fn go() {
        let src = "\
package main
type Point struct { X int }
type Shape interface { Area() int }
func (p Point) Area() int { return 0 }
func main() {}
";
        assert_eq!(outline("go", src), ["struct Point @1", "interface Shape @2", "method Area @3", "fn main @4"]);
    }

    #[test]
    fn c_and_cpp() {
        let c = "struct point { int x; };\ntypedef int id;\nint main(void) { return 0; }\n";
        assert_eq!(outline("c", c), ["struct point @0", "field x @0 [point]", "type id @1", "fn main @2"]);
        let cpp = "class Shape {\n  int area();\n};\nint Shape::area() { return 0; }\n";
        assert_eq!(outline("cpp", cpp), ["class Shape @0", "method area @1 [Shape]", "method area @3 [Shape]"]);
    }

    #[test]
    fn swift() {
        let src = "\
struct Point {
    var x: Int
    func length() -> Int { let tmp = 1; return tmp }
}
extension Point {
    func twice() {}
}
protocol Drawable { func draw() }
func main() {}
";
        assert_eq!(
            outline("swift", src),
            [
                "struct Point @0",
                "property x @1 [Point]",
                "method length @2 [Point]",
                "extension Point @4",
                "method twice @5 [extension Point]",
                "interface Drawable @7",
                "method draw @7 [Drawable]",
                "fn main @8",
            ]
        );
    }

    #[test]
    fn headers_are_read_as_cpp() {
        assert_eq!(language_for("c", "src/unit.h"), "cpp");
        assert_eq!(language_for("c", "UNIT.H"), "cpp");
        assert_eq!(language_for("c", "src/unit.c"), "c");
        assert_eq!(language_for("rust", "weird.h"), "rust");
        // A C header still lists its C definitions.
        let header = "struct point { int x; };\ntypedef int id;\nint area(struct point p);\n";
        assert_eq!(outline(language_for("c", "point.h"), header), ["struct point @0", "field x @0 [point]", "type id @1", "fn area @2"]);
        let ns = "namespace Formations {\nint Slot(int i);\n}\n";
        assert_eq!(outline("cpp", ns), ["namespace Formations @0", "fn Slot @1 [Formations]"]);
        let class = "class Unit : public Base {\npublic:\n  void Tick(float Delta);\n};\n";
        assert_eq!(outline(language_for("c", "unit.h"), class), ["class Unit @0", "method Tick @2 [Unit]"]);
    }

    #[test]
    fn unreal_macros_and_forward_declarations_are_left_out() {
        let src = "\
class AOther;
struct FOther;
UCLASS()
class AUnit : public AActor
{
\tGENERATED_BODY()
public:
\tUFUNCTION(BlueprintCallable)
\tvoid Fire();
\tDECLARE_MULTICAST_DELEGATE_OneParam(FOnHit, float);
\tUPROPERTY(Transient)
\tfloat Health = 1.0f;
\tint GetHP() const;
};
";
        let found = outline("cpp", src);
        assert!(found.iter().any(|f| f == "method Fire @8 [AUnit]"), "{found:#?}");
        assert!(found.iter().any(|f| f == "method GetHP @12 [AUnit]"), "{found:#?}");
        assert!(found.iter().any(|f| f == "field Health @11 [AUnit]"), "{found:#?}");
        for gone in [
            "AOther",
            "FOther",
            "GENERATED_BODY",
            "UFUNCTION",
            "UPROPERTY",
            "DECLARE_MULTICAST_DELEGATE_OneParam",
            "Transient",
            "BlueprintCallable",
        ] {
            assert!(!found.iter().any(|f| f.contains(&format!(" {gone} "))), "{gone} listed: {found:#?}");
        }
        assert!(macro_like("UPROPERTY") && macro_like("DECLARE_DELEGATE_OneParam") && macro_like("IO"));
        assert!(!macro_like("GetHP") && !macro_like("Tick") && !macro_like("do_thing") && !macro_like("A_b"));
    }

    #[test]
    fn c_and_cpp_fields() {
        let cpp = "\
class Panel {
\tTObjectPtr<UFont> Font;
\tTArray<TObjectPtr<UTextBlock>> Cells;
\tint32 Built = INDEX_NONE;
\tUTextBlock* Raw;
\tchar** Names;
\tint Grid[4];
\tint& Ref;
\tint A, B;
\tvoid Apply();
};
";
        assert_eq!(
            outline("cpp", cpp),
            [
                "class Panel @0",
                "field Font @1 [Panel]",
                "field Cells @2 [Panel]",
                "field Built @3 [Panel]",
                "field Raw @4 [Panel]",
                "field Names @5 [Panel]",
                "field Grid @6 [Panel]",
                "field Ref @7 [Panel]",
                "field A @8 [Panel]",
                "field B @8 [Panel]",
                "method Apply @9 [Panel]",
            ]
        );
        assert_eq!(
            outline("c", "struct point { int x; int *next; };\n"),
            ["struct point @0", "field x @0 [point]", "field next @0 [point]"]
        );
    }

    /// The breadcrumb for each 0-based line of `text`.
    fn crumbs(id: &str, text: &str) -> Vec<String> {
        let symbols = extract(id, text).expect("supported");
        (0..text.lines().count() as u32).map(|line| at_line(&symbols, line).map(Symbol::path).unwrap_or_default()).collect()
    }

    #[test]
    fn breadcrumb_follows_the_innermost_symbol() {
        let rust = "\
use x;
impl Viewer {
    fn open(&self) {
        let a = 1;
    }
}
fn main() {}
";
        assert_eq!(
            crumbs("rust", rust),
            ["", "impl Viewer", "impl Viewer › open", "impl Viewer › open", "impl Viewer › open", "impl Viewer", "main"]
        );

        // C++ captures the declarator; the body counts too. An out-of-line
        // method is scoped by its qualifier.
        let cpp = "\
class Unit {
  int Hp;
  void Tick();
};
void Unit::Tick()
{
  Hp--;
}
";
        assert_eq!(
            crumbs("cpp", cpp),
            ["Unit", "Unit › Hp", "Unit › Tick", "Unit", "Unit › Tick", "Unit › Tick", "Unit › Tick", "Unit › Tick"]
        );

        // Swift's class pattern spans the class; each method covers its own lines.
        let swift = "\
class Box {
    func a() {
    }
    func b() {}
}
";
        assert_eq!(crumbs("swift", swift), ["Box", "Box › a", "Box › a", "Box › b", "Box"]);

        let md = "# Top\n\ntext\n## Sub\nmore\n# Next\n";
        assert_eq!(crumbs("markdown", md), ["Top", "Top", "Top", "Top › Sub", "Top › Sub", "Next"]);
    }

    #[test]
    fn bash() {
        assert_eq!(outline("bash", "greet() { echo hi; }\nfunction bye { :; }\n"), ["fn greet @0", "fn bye @1"]);
    }

    #[test]
    fn markdown() {
        let src = "# Title\n\nText.\n\n## Part one\n\n### Detail\n\n## Part two\n\nSetext\n------\n";
        assert_eq!(
            outline("markdown", src),
            ["h1 Title @0", "h2 Part one @4 [Title]", "h3 Detail @6 [Title › Part one]", "h2 Part two @8 [Title]", "h2 Setext @10 [Title]",]
        );
    }

    #[test]
    fn broken_code_still_lists_what_parses() {
        let found = outline("rust", "fn ok() {}\nfn broken( {\n");
        assert_eq!(found.first().map(String::as_str), Some("fn ok @0"));
    }

    /// Timing on a 200K-line file. Run with
    /// `cargo test --release symbols::tests::large_file -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn large_file() {
        let sample = include_str!("../tests/walkthrough/sample.rs");
        let copies = 200_000 / sample.lines().count() + 1;
        let text = sample.repeat(copies);
        let start = std::time::Instant::now();
        let found = extract("rust", &text).unwrap();
        println!("{} lines, {} symbols in {:?}", text.lines().count(), found.len(), start.elapsed());
    }
}
