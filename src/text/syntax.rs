//! Languages + tree-sitter highlighting.
//!
//! Parsing is incremental (edits from the buffer log feed `Tree::edit`) and
//! highlighting only queries the byte range on screen, so cost tracks the
//! viewport, not the file. Grammars are compiled in; queries are built
//! lazily the first time a language is used.

use crate::text::buffer::AppliedEdit;
use crate::text::lite::{self, LiteSpec};
use ropey::Rope;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock};
use tree_sitter::{InputEdit, Language, Parser, Point, Query, QueryCursor, StreamingIterator, Tree};

/// Files above this size open as plain text (still fast to edit).
pub const MAX_HIGHLIGHT_BYTES: usize = 8 * 1024 * 1024;

/// Semantic token classes; the theme maps each to a color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Token {
    Text = 0,
    Keyword,
    Function,
    Type,
    String,
    Escape,
    Number,
    Constant,
    Comment,
    Attribute,
    Property,
    Tag,
    Title,
    Special,
    Punctuation,
    Link,
    Error,
    Warning,
}

fn token_for_capture(name: &str) -> Option<Token> {
    let head = name.split('.').next().unwrap_or(name);
    Some(match name {
        "string.escape" | "escape" | "string.regex" | "string.regexp" => Token::Escape,
        "variable.builtin" | "variable.special" | "variable.language" | "self" => Token::Special,
        "text.title" | "markup.heading" | "text.strong" | "markup.strong" => Token::Title,
        "text.uri" | "text.reference" | "markup.link" | "markup.link.url" | "link_uri" | "link_text" => Token::Link,
        "text.literal" | "markup.raw" | "text.code" => Token::String,
        "function.builtin" | "function.macro" => Token::Function,
        "constant.builtin" => Token::Constant,
        "tag.attribute" => Token::Attribute,
        _ => match head {
            "comment" => Token::Comment,
            "string" | "character" => Token::String,
            "number" | "float" => Token::Number,
            "boolean" | "constant" => Token::Constant,
            "keyword" | "conditional" | "repeat" | "include" | "exception" | "storageclass"
            | "operator.keyword" => Token::Keyword,
            "function" | "method" => Token::Function,
            "type" | "constructor" | "module" | "namespace" => Token::Type,
            "attribute" | "decorator" | "label" | "annotation" => Token::Attribute,
            "property" | "field" => Token::Property,
            "tag" => Token::Tag,
            "title" | "heading" => Token::Title,
            "punctuation" | "operator" => Token::Punctuation,
            "embedded" | "variable" | "spell" | "none" => return None,
            _ => return None,
        },
    })
}

/// A language the editor knows: name, file extensions, line comment and
/// (optionally) a tree-sitter grammar.
pub struct Lang {
    pub id: &'static str,
    pub name: &'static str,
    pub exts: &'static [&'static str],
    pub comment: Option<&'static str>,
    grammar: Option<fn() -> (Language, Vec<&'static str>)>,
    /// Line-based fallback highlighter when there is no grammar.
    pub lite: Option<&'static LiteSpec>,
}

impl Lang {
    pub fn has_grammar(&self) -> bool {
        self.grammar.is_some()
    }
}

macro_rules! lang {
    ($id:expr, $name:expr, [$($ext:expr),*], $comment:expr, lite $lite:expr) => {
        Lang { id: $id, name: $name, exts: &[$($ext),*], comment: $comment, grammar: None, lite: Some($lite) }
    };
    ($id:expr, $name:expr, [$($ext:expr),*], $comment:expr, $grammar:expr) => {
        Lang { id: $id, name: $name, exts: &[$($ext),*], comment: $comment, grammar: $grammar, lite: None }
    };
}

pub static LANGS: &[Lang] = &[
    lang!("text", "Plain Text", ["txt"], None, None),
    lang!("log", "Log", ["log"], None, lite &lite::LOG),
    lang!("results", "Search Results", [], None, lite &lite::RESULTS),
    lang!("rust", "Rust", ["rs"], Some("//"), Some(|| (tree_sitter_rust::LANGUAGE.into(), vec![tree_sitter_rust::HIGHLIGHTS_QUERY]))),
    lang!("python", "Python", ["py", "pyw", "pyi"], Some("#"), Some(|| (tree_sitter_python::LANGUAGE.into(), vec![tree_sitter_python::HIGHLIGHTS_QUERY]))),
    lang!("javascript", "JavaScript", ["js", "mjs", "cjs", "jsx"], Some("//"), Some(|| (
        tree_sitter_javascript::LANGUAGE.into(),
        vec![tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_javascript::JSX_HIGHLIGHT_QUERY],
    ))),
    lang!("typescript", "TypeScript", ["ts", "mts", "cts"], Some("//"), Some(|| (
        tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        vec![tree_sitter_typescript::HIGHLIGHTS_QUERY, tree_sitter_javascript::HIGHLIGHT_QUERY],
    ))),
    lang!("tsx", "TSX", ["tsx"], Some("//"), Some(|| (
        tree_sitter_typescript::LANGUAGE_TSX.into(),
        vec![
            tree_sitter_typescript::HIGHLIGHTS_QUERY,
            tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
            tree_sitter_javascript::HIGHLIGHT_QUERY,
        ],
    ))),
    lang!("json", "JSON", ["json", "jsonc", "code-workspace"], None, Some(|| (tree_sitter_json::LANGUAGE.into(), vec![tree_sitter_json::HIGHLIGHTS_QUERY]))),
    lang!("toml", "TOML", ["toml"], Some("#"), Some(|| (tree_sitter_toml_ng::LANGUAGE.into(), vec![tree_sitter_toml_ng::HIGHLIGHTS_QUERY]))),
    lang!("markdown", "Markdown", ["md", "markdown"], None, Some(|| (tree_sitter_md::LANGUAGE.into(), vec![tree_sitter_md::HIGHLIGHT_QUERY_BLOCK]))),
    lang!("html", "HTML", ["html", "htm", "xhtml"], None, Some(|| (tree_sitter_html::LANGUAGE.into(), vec![tree_sitter_html::HIGHLIGHTS_QUERY]))),
    lang!("xml", "XML", ["xml", "svg", "xaml", "csproj", "props", "targets", "manifest", "resx"], None, Some(|| (tree_sitter_html::LANGUAGE.into(), vec![tree_sitter_html::HIGHLIGHTS_QUERY]))),
    lang!("css", "CSS", ["css"], None, Some(|| (tree_sitter_css::LANGUAGE.into(), vec![tree_sitter_css::HIGHLIGHTS_QUERY]))),
    lang!("c", "C", ["c", "h"], Some("//"), Some(|| (tree_sitter_c::LANGUAGE.into(), vec![tree_sitter_c::HIGHLIGHT_QUERY]))),
    lang!("cpp", "C++", ["cpp", "cxx", "cc", "hpp", "hxx", "hh", "inl", "ipp"], Some("//"), Some(|| (
        tree_sitter_cpp::LANGUAGE.into(),
        vec![tree_sitter_cpp::HIGHLIGHT_QUERY, tree_sitter_c::HIGHLIGHT_QUERY],
    ))),
    lang!("csharp", "C#", ["cs", "csx"], Some("//"), Some(|| (tree_sitter_c_sharp::LANGUAGE.into(), vec![tree_sitter_c_sharp::HIGHLIGHTS_QUERY]))),
    lang!("go", "Go", ["go"], Some("//"), Some(|| (tree_sitter_go::LANGUAGE.into(), vec![tree_sitter_go::HIGHLIGHTS_QUERY]))),
    lang!("java", "Java", ["java"], Some("//"), Some(|| (tree_sitter_java::LANGUAGE.into(), vec![tree_sitter_java::HIGHLIGHTS_QUERY]))),
    lang!("bash", "Shell", ["sh", "bash", "zsh"], Some("#"), Some(|| (tree_sitter_bash::LANGUAGE.into(), vec![tree_sitter_bash::HIGHLIGHT_QUERY]))),
    lang!("yaml", "YAML", ["yml", "yaml"], Some("#"), Some(|| (tree_sitter_yaml::LANGUAGE.into(), vec![tree_sitter_yaml::HIGHLIGHTS_QUERY]))),
    lang!("lua", "Lua", ["lua"], Some("--"), Some(|| (tree_sitter_lua::LANGUAGE.into(), vec![tree_sitter_lua::HIGHLIGHTS_QUERY]))),
    lang!("php", "PHP", ["php", "phtml"], Some("//"), lite &lite::PHP),
    lang!("ruby", "Ruby", ["rb", "rake", "gemspec"], Some("#"), lite &lite::RUBY),
    lang!("sql", "SQL", ["sql"], Some("--"), lite &lite::SQL),
    lang!("ini", "INI", ["ini", "cfg", "conf", "inf", "reg", "editorconfig", "gitconfig", "properties"], Some(";"), lite &lite::INI),
    lang!("batch", "Batch", ["bat", "cmd"], Some("REM"), lite &lite::BATCH),
    lang!("powershell", "PowerShell", ["ps1", "psm1", "psd1"], Some("#"), lite &lite::POWERSHELL),
];

pub fn plain() -> &'static Lang {
    &LANGS[0]
}

pub fn by_id(id: &str) -> Option<&'static Lang> {
    LANGS.iter().find(|l| l.id == id)
}

pub fn for_path(path: Option<&std::path::Path>) -> &'static Lang {
    let Some(path) = path else { return plain() };
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    match name.as_str() {
        "makefile" | "dockerfile" | ".bashrc" | ".zshrc" | ".profile" => return by_id("bash").unwrap(),
        "cargo.lock" => return by_id("toml").unwrap(),
        ".gitignore" | ".gitattributes" => return plain(),
        _ => {}
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    LANGS.iter().find(|l| l.exts.contains(&ext.as_str())).unwrap_or(plain())
}

/// Compiled query + capture -> token table, shared by all docs of a language.
struct Compiled {
    language: Language,
    query: Query,
    tokens: Vec<Option<Token>>,
}

/// Compiled queries, shared across threads so startup can build the
/// active language's query in the background while the window appears.
static COMPILED: OnceLock<Mutex<HashMap<&'static str, Option<Arc<Compiled>>>>> = OnceLock::new();

fn compiled(lang: &'static Lang) -> Option<Arc<Compiled>> {
    let cache = COMPILED.get_or_init(|| Mutex::new(HashMap::new()));
    // Holding the lock while compiling makes a racing caller wait for the
    // in-flight compile instead of duplicating it.
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    map.entry(lang.id)
        .or_insert_with(|| {
            let (language, sources) = (lang.grammar?)();
            // Try the full query set, then progressively fewer parts
            // (combined queries can reference nodes a dialect lacks).
            let mut query = None;
            for n in (1..=sources.len()).rev() {
                let source: String = sources[..n].join("\n");
                if let Ok(q) = Query::new(&language, &source) {
                    query = Some(q);
                    break;
                }
            }
            let query = query?;
            let tokens = query.capture_names().iter().map(|n| token_for_capture(n)).collect();
            Some(Arc::new(Compiled { language, query, tokens }))
        })
        .clone()
}

/// Compile `lang`'s query and parse `rope` on a background thread
/// (startup: overlaps with window / render-target creation). The editor
/// adopts the tree with [`Syntax::from_background`].
pub fn parse_in_background(lang: &'static Lang, rope: Rope) -> Option<std::sync::mpsc::Receiver<Option<Tree>>> {
    if !lang.has_grammar() || rope.len_bytes() > MAX_HIGHLIGHT_BYTES {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let tree = compiled(lang).and_then(|c| {
            let mut parser = Parser::new();
            parser.set_language(&c.language).ok()?;
            parse_rope(&mut parser, &rope, None)
        });
        let _ = tx.send(tree);
    });
    Some(rx)
}

fn parse_rope(parser: &mut Parser, rope: &Rope, old: Option<&Tree>) -> Option<Tree> {
    let len = rope.len_bytes();
    let mut read = |byte: usize, _: Point| -> &[u8] {
        if byte >= len {
            return &[];
        }
        let (chunk, chunk_start, _, _) = rope.chunk_at_byte(byte);
        &chunk.as_bytes()[byte - chunk_start..]
    };
    parser.parse_with_options(&mut read, old, None)
}

/// Per-document syntax state.
pub struct Syntax {
    compiled: Arc<Compiled>,
    parser: Parser,
    tree: Option<Tree>,
    stale: bool,
    cursor: QueryCursor,
}

impl Syntax {
    pub fn new(lang: &'static Lang, rope: &Rope) -> Option<Self> {
        if rope.len_bytes() > MAX_HIGHLIGHT_BYTES {
            return None;
        }
        let compiled = compiled(lang)?;
        let mut parser = Parser::new();
        parser.set_language(&compiled.language).ok()?;
        Some(Self { compiled, parser, tree: None, stale: true, cursor: QueryCursor::new() })
    }

    pub fn edit(&mut self, e: &AppliedEdit) {
        if let Some(tree) = &mut self.tree {
            tree.edit(&InputEdit {
                start_byte: e.start_byte,
                old_end_byte: e.old_end_byte,
                new_end_byte: e.new_end_byte,
                start_position: Point::new(e.start_point.0, e.start_point.1),
                old_end_position: Point::new(e.old_end_point.0, e.old_end_point.1),
                new_end_position: Point::new(e.new_end_point.0, e.new_end_point.1),
            });
        }
        self.stale = true;
    }

    /// Adopt a tree parsed off-thread for exactly this text.
    pub fn from_background(lang: &'static Lang, rope: &Rope, tree: Tree) -> Option<Self> {
        let mut s = Self::new(lang, rope)?;
        s.tree = Some(tree);
        s.stale = false;
        Some(s)
    }

    /// The current tree for `rope` (reparsed if edits made it stale).
    pub fn tree(&mut self, rope: &Rope) -> Option<&Tree> {
        self.reparse(rope);
        self.tree.as_ref()
    }

    fn reparse(&mut self, rope: &Rope) {
        if !self.stale {
            return;
        }
        self.tree = parse_rope(&mut self.parser, rope, self.tree.as_ref());
        self.stale = false;
    }

    /// Highlight spans (absolute byte ranges, sorted, non-overlapping) for
    /// `range`. Inner captures override outer ones; for the same node the
    /// first matching pattern wins (tree-sitter-highlight semantics).
    pub fn highlight(&mut self, rope: &Rope, range: Range<usize>) -> Vec<(Range<usize>, Token)> {
        self.reparse(rope);
        let Some(tree) = &self.tree else { return Vec::new() };
        let compiled = &self.compiled;
        self.cursor.set_byte_range(range.clone());
        let text = |node: tree_sitter::Node| {
            let r = node.byte_range();
            rope.byte_slice(r.start.min(rope.len_bytes())..r.end.min(rope.len_bytes()))
                .chunks()
                .map(str::as_bytes)
        };
        let mut caps: Vec<(usize, usize, usize, Token)> = Vec::new();
        let mut it = self.cursor.captures(&compiled.query, tree.root_node(), text);
        while let Some((m, index)) = it.next() {
            let cap = m.captures()[*index];
            if let Some(Some(token)) = compiled.tokens.get(cap.index as usize) {
                let r = cap.node.byte_range();
                if r.end > range.start && r.start < range.end && r.start < r.end {
                    caps.push((r.start, r.end, m.pattern_index, *token));
                }
            }
        }
        // Outer first, then inner; same node: lowest pattern first.
        caps.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
        caps.dedup_by(|b, a| a.0 == b.0 && a.1 == b.1);

        let base = range.start;
        let mut paint = vec![Token::Text; range.end - range.start];
        for (start, end, _, token) in caps {
            let s = start.max(range.start) - base;
            let e = end.min(range.end) - base;
            paint[s..e].fill(token);
        }
        let mut spans: Vec<(Range<usize>, Token)> = Vec::new();
        let mut i = 0;
        while i < paint.len() {
            let token = paint[i];
            let start = i;
            while i < paint.len() && paint[i] == token {
                i += 1;
            }
            if token != Token::Text {
                spans.push((base + start..base + i, token));
            }
        }
        spans
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_grammar_compiles_a_query() {
        for lang in LANGS.iter().filter(|l| l.has_grammar()) {
            assert!(compiled(lang).is_some(), "query failed for {}", lang.id);
        }
    }

    #[test]
    fn rust_keywords_highlight() {
        let rope = Rope::from_str("fn main() { let x = 1; }");
        let mut syntax = Syntax::new(by_id("rust").unwrap(), &rope).unwrap();
        let spans = syntax.highlight(&rope, 0..rope.len_bytes());
        assert!(spans.iter().any(|(r, t)| *r == (0..2) && *t == Token::Keyword));
        // tree-sitter-rust captures integer literals as @constant.builtin.
        assert!(spans.iter().any(|(r, t)| *r == (20..21) && *t == Token::Constant));
    }

    #[test]
    fn extension_lookup() {
        use std::path::Path;
        assert_eq!(for_path(Some(Path::new("a/b.RS"))).id, "rust");
        assert_eq!(for_path(Some(Path::new("x.tsx"))).id, "tsx");
        assert_eq!(for_path(Some(Path::new("notes"))).id, "text");
    }
}

#[cfg(test)]
mod timing {
    use super::*;
    #[test]
    #[ignore]
    fn print_highlight_timings() {
        let text = std::fs::read_to_string("src/editor/view.rs").unwrap();
        let rope = Rope::from_str(&text);
        let t = std::time::Instant::now();
        let lang = by_id("rust").unwrap();
        compiled(lang);
        let compile = t.elapsed();
        let mut s = Syntax::new(lang, &rope).unwrap();
        let t = std::time::Instant::now();
        s.reparse(&rope);
        let parse = t.elapsed();
        let t = std::time::Instant::now();
        let end = rope.line_to_byte(80);
        let spans = s.highlight(&rope, 0..end);
        let hl = t.elapsed();
        eprintln!("compile {compile:?} parse {parse:?} highlight(80 lines) {hl:?} spans {}", spans.len());
    }
}
