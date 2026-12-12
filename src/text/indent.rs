//! Small text heuristics: a file's indentation style, and `path:line:col`
//! targets (compiler output, grep, stack traces).

use std::path::{Path, PathBuf};

/// (hard tabs, width) from the first lines of a file; None when the file
/// has no indentation to go by.
pub fn detect<'a>(lines: impl Iterator<Item = &'a str>) -> Option<(bool, usize)> {
    let (mut tabs, mut spaces) = (0usize, 0usize);
    // Histogram of indent changes between consecutive indented lines.
    let mut deltas = [0usize; 9];
    let mut prev = 0usize;
    for line in lines.take(2_000) {
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with('\t') {
            tabs += 1;
            continue;
        }
        let n = line.len() - line.trim_start_matches(' ').len();
        if n > 0 {
            spaces += 1;
        }
        // A lone space before `*` is a block comment, not indentation.
        let comment = line.trim_start().starts_with('*');
        if !comment {
            let d = n.abs_diff(prev);
            if (2..=8).contains(&d) {
                deltas[d] += 1;
            }
            prev = n;
        }
    }
    if tabs == 0 && spaces == 0 {
        return None;
    }
    if tabs > spaces {
        return Some((true, 4));
    }
    // Prefer the smallest width that explains most changes (4 vs 2 vs 8).
    let best = [2usize, 4, 8].into_iter().max_by_key(|&w| (deltas[w] * 10) + if w == 4 { 1 } else { 0 })?;
    if deltas[best] == 0 {
        return None;
    }
    Some((false, best))
}

/// Split `C:\src\main.rs:42:7` into the path and a 1-based line / column.
/// Only splits when the whole string isn't itself an existing file.
/// Also accepts `file:42:` and MSVC's `file(42)` / `file(42,7)`.
pub fn split_target(s: &str) -> (PathBuf, Option<usize>, Option<usize>) {
    use std::sync::OnceLock;
    static RE: OnceLock<[regex::Regex; 2]> = OnceLock::new();
    let whole = PathBuf::from(s);
    if whole.is_file() {
        return (whole, None, None);
    }
    let [colon, paren] = RE.get_or_init(|| {
        [
            regex::Regex::new(r"^(.+?[^:\\/]):(\d+)(?::(\d+))?:?$").unwrap(),
            regex::Regex::new(r"^(.+)\((\d+)(?:,\s*(\d+))?\)$").unwrap(),
        ]
    });
    for re in [colon, paren] {
        if let Some(c) = re.captures(s.trim()) {
            let path = &c[1];
            // `C:42` is a drive, not a file.
            if path.len() < 2 {
                continue;
            }
            let n = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<usize>().ok()).filter(|n| *n > 0);
            return (PathBuf::from(path), n(2), n(3));
        }
    }
    (whole, None, None)
}

/// The path part of a target, made absolute against `base`.
pub fn resolve(base: &Path, p: &Path) -> PathBuf {
    if p.is_absolute() { p.to_path_buf() } else { base.join(p) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_indent_styles() {
        let two = "fn a() {\n  if x {\n    y();\n  }\n}\n";
        assert_eq!(detect(two.lines()), Some((false, 2)));
        let four = "def a():\n    if x:\n        y()\n    return 1\n";
        assert_eq!(detect(four.lines()), Some((false, 4)));
        let tabs = "a {\n\tb;\n\t\tc;\n}\n";
        assert_eq!(detect(tabs.lines()), Some((true, 4)));
        assert_eq!(detect("plain\ntext\n".lines()), None);
        let doc = "/**\n * docs\n */\nfn a() {\n    b();\n}\n";
        assert_eq!(detect(doc.lines()), Some((false, 4)));
    }

    #[test]
    fn splits_targets() {
        assert_eq!(split_target(r"C:\x\main.rs:42:7"), (PathBuf::from(r"C:\x\main.rs"), Some(42), Some(7)));
        assert_eq!(split_target(r"C:\x\main.rs:42"), (PathBuf::from(r"C:\x\main.rs"), Some(42), None));
        assert_eq!(split_target(r"src\main.rs:9:"), (PathBuf::from(r"src\main.rs"), Some(9), None));
        assert_eq!(split_target(r"C:\x\main.cpp(120)"), (PathBuf::from(r"C:\x\main.cpp"), Some(120), None));
        assert_eq!(split_target(r"C:\x\main.rs"), (PathBuf::from(r"C:\x\main.rs"), None, None));
    }
}
