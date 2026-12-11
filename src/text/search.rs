//! Find / replace over a buffer snapshot (plain, whole word, case, regex).

use regex::{Regex, RegexBuilder};
use ropey::Rope;
use std::ops::Range;

/// Highlight / count at most this many matches (huge logs stay responsive).
pub const MATCH_LIMIT: usize = 20_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

pub fn compile(pattern: &str, opts: &SearchOptions) -> Result<Regex, String> {
    let mut source = if opts.regex { pattern.to_string() } else { regex::escape(pattern) };
    if opts.whole_word {
        source = format!(r"\b(?:{source})\b");
    }
    RegexBuilder::new(&source)
        .case_insensitive(!opts.case_sensitive)
        .multi_line(true)
        .build()
        .map_err(|e| e.to_string().lines().last().unwrap_or("invalid regex").trim().to_string())
}

/// All matches as char ranges (empty matches skipped), capped at MATCH_LIMIT.
/// Returns the ranges and whether the cap was hit.
pub fn find_all(haystack: &str, re: &Regex) -> (Vec<Range<usize>>, bool) {
    let mut out = Vec::new();
    let (mut last_byte, mut last_char) = (0usize, 0usize);
    for m in re.find_iter(haystack) {
        if m.start() == m.end() {
            continue;
        }
        if out.len() == MATCH_LIMIT {
            return (out, true);
        }
        let start = last_char + haystack[last_byte..m.start()].chars().count();
        let end = start + haystack[m.start()..m.end()].chars().count();
        last_byte = m.end();
        last_char = end;
        out.push(start..end);
    }
    (out, false)
}

/// Replacement text for one match (expands `$1` etc. in regex mode).
pub fn replacement_for(rope: &Rope, range: Range<usize>, re: &Regex, replace: &str, opts: &SearchOptions) -> String {
    if !opts.regex {
        return replace.to_string();
    }
    let matched = rope.slice(range).to_string();
    match re.captures(&matched) {
        Some(caps) => {
            let mut out = String::new();
            caps.expand(replace, &mut out);
            out
        }
        None => replace.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_case_insensitive_by_default() {
        let re = compile("ab", &SearchOptions::default()).unwrap();
        let (m, capped) = find_all("Ab xab", &re);
        assert_eq!(m, vec![0..2, 4..6]);
        assert!(!capped);
    }

    #[test]
    fn whole_word_and_unicode_offsets() {
        let opts = SearchOptions { whole_word: true, ..Default::default() };
        let re = compile("é", &opts).unwrap();
        let (m, _) = find_all("aé é", &re);
        assert_eq!(m, vec![3..4]);
    }

    #[test]
    fn regex_replacement_expands_groups() {
        let opts = SearchOptions { regex: true, case_sensitive: true, ..Default::default() };
        let re = compile(r"(\w+)@(\w+)", &opts).unwrap();
        let rope = Rope::from_str("x a@b y");
        assert_eq!(replacement_for(&rope, 2..5, &re, "$2@$1", &opts), "b@a");
    }
}
