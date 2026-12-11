//! Tiny line-based highlighter for languages where a tree-sitter grammar
//! would be bloat (the SQL grammar alone is ~13 MB of tables): comments,
//! strings, numbers, keywords, INI sections/keys and log levels.

use super::syntax::Token;

pub struct LiteSpec {
    pub comments: &'static [&'static str],
    pub keywords: &'static [&'static str],
    pub case_insensitive: bool,
    /// `[section]` and `key =` (INI / .properties / .reg).
    pub ini: bool,
    /// ERROR / WARN levels in log files.
    pub log: bool,
    /// `$variables` (PowerShell) / `%vars%` (Batch).
    pub variables: bool,
}

pub static SQL: LiteSpec = LiteSpec {
    comments: &["--"],
    keywords: &[
        "select", "from", "where", "and", "or", "not", "insert", "into", "values", "update", "set", "delete", "create", "table",
        "drop", "alter", "add", "index", "view", "join", "inner", "left", "right", "outer", "full", "on", "as", "group", "by",
        "order", "having", "limit", "offset", "union", "all", "distinct", "case", "when", "then", "else", "end", "null", "is",
        "in", "exists", "between", "like", "primary", "key", "foreign", "references", "default", "unique", "constraint", "with",
        "begin", "commit", "rollback", "transaction", "returns", "return", "declare", "function", "procedure", "trigger", "asc",
        "desc", "count", "sum", "avg", "min", "max", "integer", "int", "text", "varchar", "boolean", "true", "false", "if",
    ],
    case_insensitive: true,
    ini: false,
    log: false,
    variables: false,
};

pub static INI: LiteSpec = LiteSpec { comments: &[";", "#"], keywords: &["true", "false", "yes", "no", "on", "off"], case_insensitive: true, ini: true, log: false, variables: false };

pub static BATCH: LiteSpec = LiteSpec {
    comments: &["rem ", "::", "@rem "],
    keywords: &[
        "echo", "set", "if", "else", "goto", "call", "for", "in", "do", "exit", "not", "exist", "errorlevel", "defined", "setlocal",
        "endlocal", "shift", "pushd", "popd", "start", "cd", "del", "copy", "move", "mkdir", "rmdir", "off", "on", "equ", "neq",
    ],
    case_insensitive: true,
    ini: false,
    log: false,
    variables: true,
};

pub static POWERSHELL: LiteSpec = LiteSpec {
    comments: &["#"],
    keywords: &[
        "function", "param", "if", "else", "elseif", "foreach", "for", "while", "do", "switch", "return", "try", "catch",
        "finally", "throw", "begin", "process", "end", "break", "continue", "in", "class", "using", "filter", "trap",
    ],
    case_insensitive: true,
    ini: false,
    log: false,
    variables: true,
};

pub static LOG: LiteSpec = LiteSpec { comments: &[], keywords: &[], case_insensitive: false, ini: false, log: true, variables: false };

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Highlight one line; spans are char offsets within the line.
pub fn highlight_line(line: &str, spec: &LiteSpec) -> Vec<(usize, usize, Token)> {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let mut out = Vec::new();
    let lower: String = line.to_lowercase();
    let lower_chars: Vec<char> = lower.chars().collect();
    // Comment starting after leading whitespace (and anywhere for '--'/'#').
    let starts_with_at = |i: usize, pat: &str| -> bool {
        let hay = if spec.case_insensitive && lower_chars.len() == n { &lower_chars } else { &chars };
        let p: Vec<char> = pat.chars().collect();
        i + p.len() <= n && hay[i..i + p.len()] == p[..]
    };
    let first = chars.iter().position(|c| !c.is_whitespace()).unwrap_or(n);
    if spec.ini && first < n && chars[first] == '[' {
        out.push((first, n, Token::Tag));
        return out;
    }
    if spec.log {
        for (word, token) in [("ERROR", Token::Error), ("FATAL", Token::Error), ("WARN", Token::Warning), ("WARNING", Token::Warning)] {
            let mut from = 0;
            while let Some(i) = line[from..].find(word) {
                let b = from + i;
                let start = line[..b].chars().count();
                let end = start + word.chars().count();
                let left_ok = start == 0 || !is_word(chars[start - 1]);
                let right_ok = end >= n || !is_word(chars[end]);
                if left_ok && right_ok {
                    out.push((start, end, token));
                }
                from = b + word.len();
            }
        }
    }
    let mut i = 0;
    let mut key_done = false;
    while i < n {
        let c = chars[i];
        // Word-like comment markers ("rem ") only count at line start.
        if spec.comments.iter().any(|p| starts_with_at(i, p) && (!p.ends_with(' ') || i == first)) {
            out.push((i, n, Token::Comment));
            break;
        }
        if spec.ini && !key_done && i == first {
            if let Some(eq) = chars.iter().position(|ch| *ch == '=' || *ch == ':') {
                if eq > i {
                    out.push((i, eq, Token::Property));
                    key_done = true;
                    i = eq + 1;
                    continue;
                }
            }
        }
        if (c == '"' || c == '\'') && !spec.log {
            let start = i;
            i += 1;
            while i < n && chars[i] != c {
                i += if chars[i] == '\\' && !spec.case_insensitive { 2 } else { 1 };
            }
            i = (i + 1).min(n);
            out.push((start, i, Token::String));
            continue;
        }
        if spec.variables && (c == '$' || c == '%') {
            let start = i;
            i += 1;
            while i < n && (is_word(chars[i]) || chars[i] == ':') {
                i += 1;
            }
            if c == '%' && i < n && chars[i] == '%' {
                i += 1;
            }
            if i > start + 1 {
                out.push((start, i, Token::Special));
            }
            continue;
        }
        if c.is_ascii_digit() && (i == 0 || !is_word(chars[i - 1])) {
            let start = i;
            while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_' || (spec.log && matches!(chars[i], ':' | '-'))) {
                i += 1;
            }
            out.push((start, i, Token::Number));
            continue;
        }
        if is_word(c) {
            let start = i;
            while i < n && is_word(chars[i]) {
                i += 1;
            }
            if !spec.keywords.is_empty() {
                let w: String = if spec.case_insensitive { lower_chars[start..i].iter().collect() } else { chars[start..i].iter().collect() };
                if spec.keywords.contains(&w.as_str()) {
                    out.push((start, i, Token::Keyword));
                }
            }
            continue;
        }
        i += 1;
    }
    out.sort_by_key(|s| s.0);
    // Drop overlaps (log level inside an earlier span etc.): first wins.
    let mut clean: Vec<(usize, usize, Token)> = Vec::new();
    for s in out {
        if clean.last().map(|l| s.0 >= l.1).unwrap_or(true) {
            clean.push(s);
        }
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_keywords_strings_comments() {
        let spans = highlight_line("SELECT name FROM t WHERE x = 'a' -- hi", &SQL);
        assert_eq!(spans[0], (0, 6, Token::Keyword));
        assert!(spans.contains(&(29, 32, Token::String)));
        assert_eq!(spans.last().unwrap().2, Token::Comment);
    }

    #[test]
    fn ini_sections_and_keys() {
        assert_eq!(highlight_line("[core]", &INI), vec![(0, 6, Token::Tag)]);
        assert_eq!(highlight_line("name = x", &INI)[0], (0, 5, Token::Property));
    }

    #[test]
    fn log_levels() {
        let spans = highlight_line("2026-12-12 [ERROR] boom", &LOG);
        assert!(spans.contains(&(12, 17, Token::Error)));
        assert_eq!(spans[0].2, Token::Number);
    }
}
