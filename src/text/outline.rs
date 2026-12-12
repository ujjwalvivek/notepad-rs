//! Document outline from the syntax tree: the definitions a reader thinks
//! in (functions, types, impls, sections, tables, multi-line keys).
//! Powers "Go to Symbol" (`@` in the command bar) and sticky scroll.
//!
//! Per language it's a list of node kinds, not a query, so a kind a
//! grammar lacks simply never matches.

use ropey::Rope;
use tree_sitter::{Node, Point, Tree};

#[derive(Debug, Clone, PartialEq)]
pub struct Symbol {
    pub name: String,
    /// Short label: fn, struct, class, #...
    pub kind: &'static str,
    /// First line of the definition (0-based).
    pub line: usize,
    /// Last line it covers.
    pub end_line: usize,
    /// Nesting among symbols (0 = top level).
    pub depth: usize,
}

/// (node kind, label) per language.
fn kinds(lang: &str) -> &'static [(&'static str, &'static str)] {
    match lang {
        "rust" => &[
            ("function_item", "fn"),
            ("function_signature_item", "fn"),
            ("impl_item", "impl"),
            ("struct_item", "struct"),
            ("enum_item", "enum"),
            ("union_item", "union"),
            ("trait_item", "trait"),
            ("mod_item", "mod"),
            ("macro_definition", "macro"),
            ("type_item", "type"),
            ("const_item", "const"),
            ("static_item", "static"),
        ],
        "python" => &[("function_definition", "def"), ("class_definition", "class")],
        "javascript" | "typescript" | "tsx" => &[
            ("function_declaration", "fn"),
            ("generator_function_declaration", "fn"),
            ("class_declaration", "class"),
            ("abstract_class_declaration", "class"),
            ("method_definition", "method"),
            ("interface_declaration", "interface"),
            ("type_alias_declaration", "type"),
            ("enum_declaration", "enum"),
            ("internal_module", "namespace"),
        ],
        "c" => &[("function_definition", "fn"), ("struct_specifier", "struct"), ("enum_specifier", "enum"), ("union_specifier", "union")],
        "cpp" => &[
            ("function_definition", "fn"),
            ("class_specifier", "class"),
            ("struct_specifier", "struct"),
            ("enum_specifier", "enum"),
            ("union_specifier", "union"),
            ("namespace_definition", "namespace"),
        ],
        "csharp" => &[
            ("namespace_declaration", "namespace"),
            ("file_scoped_namespace_declaration", "namespace"),
            ("class_declaration", "class"),
            ("struct_declaration", "struct"),
            ("interface_declaration", "interface"),
            ("enum_declaration", "enum"),
            ("record_declaration", "record"),
            ("method_declaration", "method"),
            ("constructor_declaration", "ctor"),
            ("property_declaration", "prop"),
        ],
        "go" => &[("function_declaration", "func"), ("method_declaration", "method"), ("type_spec", "type")],
        "java" => &[
            ("class_declaration", "class"),
            ("interface_declaration", "interface"),
            ("enum_declaration", "enum"),
            ("record_declaration", "record"),
            ("method_declaration", "method"),
            ("constructor_declaration", "ctor"),
        ],
        "bash" => &[("function_definition", "fn")],
        "lua" => &[("function_declaration", "function")],
        "markdown" => &[("section", "#")],
        "toml" => &[("table", "table"), ("table_array_element", "table")],
        "json" => &[("pair", "key")],
        "yaml" => &[("block_mapping_pair", "key")],
        "css" => &[("rule_set", "rule"), ("media_statement", "@media"), ("keyframes_statement", "@keyframes")],
        _ => &[],
    }
}

/// Whether `lang` has an outline at all.
pub fn supported(lang: &str) -> bool {
    !kinds(lang).is_empty()
}

fn first_line(rope: &Rope, node: Node) -> String {
    let r = node.byte_range();
    let end = r.end.min(rope.len_bytes());
    let text = rope.byte_slice(r.start.min(end)..end);
    let mut s: String = text.chars().take_while(|c| *c != '\n').take(120).collect();
    s = s.trim().trim_end_matches('{').trim_end().to_string();
    if s.chars().count() > 80 {
        s = s.chars().take(80).collect::<String>() + "…";
    }
    s
}

fn name_of(rope: &Rope, node: Node) -> String {
    match node.kind() {
        // `# Heading` -> `Heading`
        "section" => return first_line(rope, node).trim_start_matches('#').trim().to_string(),
        "pair" | "block_mapping_pair" => {
            if let Some(k) = node.child_by_field_name("key") {
                return first_line(rope, k).trim_matches(['"', '\'']).to_string();
            }
        }
        _ => {}
    }
    if let Some(n) = node.child_by_field_name("name") {
        return first_line(rope, n);
    }
    // C / C++: the identifier at the bottom of the declarator chain.
    if let Some(mut d) = node.child_by_field_name("declarator") {
        while let Some(inner) = d.child_by_field_name("declarator") {
            d = inner;
        }
        return first_line(rope, d);
    }
    first_line(rope, node)
}

fn end_line(node: Node) -> usize {
    let e = node.end_position();
    // A node ending at column 0 really ends on the line before.
    if e.column == 0 && e.row > node.start_position().row { e.row - 1 } else { e.row }
}

/// The symbol for `node`, if it is a definition worth listing.
fn symbol(rope: &Rope, lang: &str, node: Node, depth: usize) -> Option<Symbol> {
    let kind = node.kind();
    let label = kinds(lang).iter().find(|(k, _)| *k == kind)?.1;
    let (line, end) = (node.start_position().row, end_line(node));
    match kind {
        // Type references (`struct foo x;`) aren't definitions.
        "struct_specifier" | "enum_specifier" | "union_specifier" | "class_specifier" if node.child_by_field_name("body").is_none() => {
            return None;
        }
        // Keys only count when they open a block.
        "pair" | "block_mapping_pair" if end == line => return None,
        _ => {}
    }
    let name = name_of(rope, node);
    if name.is_empty() {
        return None;
    }
    Some(Symbol { name, kind: label, line, end_line: end, depth })
}

/// Every symbol in document order, with nesting depth.
pub fn outline(tree: &Tree, rope: &Rope, lang: &str) -> Vec<Symbol> {
    if !supported(lang) {
        return Vec::new();
    }
    let mut out = Vec::new();
    // (node, symbol depth of its children)
    let mut stack = vec![(tree.root_node(), 0usize)];
    let mut cursor = tree.walk();
    while let Some((node, depth)) = stack.pop() {
        let mut child_depth = depth;
        if let Some(sym) = symbol(rope, lang, node, depth) {
            out.push(sym);
            child_depth = depth + 1;
        }
        let children: Vec<Node> = node.children(&mut cursor).collect();
        for c in children.into_iter().rev() {
            stack.push((c, child_depth));
        }
        if out.len() >= 20_000 {
            break;
        }
    }
    out
}

/// Definitions that enclose `line` and start above it, outermost first
/// (the sticky-scroll headers for a viewport whose top line is `line`).
pub fn scopes_at(tree: &Tree, rope: &Rope, lang: &str, line: usize) -> Vec<Symbol> {
    if !supported(lang) || line >= rope.len_lines() {
        return Vec::new();
    }
    let point = Point::new(line, 0);
    let Some(mut node) = tree.root_node().descendant_for_point_range(point, point) else { return Vec::new() };
    let mut out = Vec::new();
    loop {
        if let Some(sym) = symbol(rope, lang, node, 0) {
            if sym.line < line && sym.end_line >= line {
                out.push(sym);
            }
        }
        match node.parent() {
            Some(p) => node = p,
            None => break,
        }
    }
    out.reverse();
    for (d, s) in out.iter_mut().enumerate() {
        s.depth = d;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::syntax::{by_id, Syntax};

    fn tree(lang: &str, src: &str) -> (Tree, Rope) {
        let rope = Rope::from_str(src);
        let mut s = Syntax::new(by_id(lang).unwrap(), &rope).unwrap();
        (s.tree(&rope).unwrap().clone(), rope)
    }

    #[test]
    fn rust_outline_and_scopes() {
        let src = "mod a {\n    struct S;\n    impl S {\n        fn go(&self) {\n            let x = 1;\n        }\n    }\n}\n";
        let (t, r) = tree("rust", src);
        let names: Vec<(String, usize)> = outline(&t, &r, "rust").into_iter().map(|s| (s.name, s.depth)).collect();
        assert_eq!(names, [("a".into(), 0), ("S".into(), 1), ("impl S".into(), 1), ("go".into(), 2)]);
        let scopes: Vec<String> = scopes_at(&t, &r, "rust", 4).into_iter().map(|s| s.name).collect();
        assert_eq!(scopes, ["a", "impl S", "go"]);
    }

    #[test]
    fn markdown_sections_and_c_functions() {
        let (t, r) = tree("markdown", "# Top\n\ntext\n\n## Sub\n\nmore\n");
        let names: Vec<String> = outline(&t, &r, "markdown").into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["Top", "Sub"]);
        let (t, r) = tree("c", "struct P;\nstatic int add(int a, int b) {\n  return a + b;\n}\n");
        let names: Vec<String> = outline(&t, &r, "c").into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["add"]);
    }
}
