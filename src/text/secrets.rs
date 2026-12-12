//! Secret detection for the inline masker: finds token-like values in one
//! line of text. Three nets, from precise to broad:
//!
//! 1. Known formats (GitHub, GitLab, OpenAI / Anthropic, AWS, Slack,
//!    Stripe, Google, npm, Hugging Face, JWTs, `Bearer ...`, URL passwords).
//! 2. Values assigned to secret-ish keys (`API_KEY=`, `"password":`,
//!    `client_secret =`...), in any config or code syntax.
//! 3. Anything else that *looks* random: long, mixed-case, digits, and
//!    switching character classes far more often than words do.
//!
//! Only the value is returned (char ranges), never the key.

use std::ops::Range;
use std::sync::OnceLock;

use regex::Regex;

/// Lines longer than this are only scanned in their first part.
const MAX_SCAN: usize = 8_000;

struct Nets {
    known: Regex,
    keyed: Regex,
    bearer: Regex,
    url: Regex,
    generic: Regex,
}

fn nets() -> &'static Nets {
    static N: OnceLock<Nets> = OnceLock::new();
    N.get_or_init(|| Nets {
        known: Regex::new(concat!(
            r"\b(?:",
            r"gh[pousr]_[A-Za-z0-9]{20,}",
            r"|github_pat_[A-Za-z0-9_]{20,}",
            r"|glpat-[A-Za-z0-9_\-]{20,}",
            r"|sk-(?:ant-|proj-|live-)?[A-Za-z0-9_\-]{20,}",
            r"|xox[abprs]-[A-Za-z0-9\-]{10,}",
            r"|(?:AKIA|ASIA)[0-9A-Z]{16}",
            r"|AIza[0-9A-Za-z_\-]{35}",
            r"|(?:sk|pk|rk)_(?:live|test)_[0-9A-Za-z]{16,}",
            r"|npm_[A-Za-z0-9]{30,}",
            r"|hf_[A-Za-z0-9]{30,}",
            r"|eyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}",
            r")"
        ))
        .unwrap(),
        // key (containing a secret word as a whole part) + separator + value
        keyed: Regex::new(concat!(
            r##"(?i)(?:^|[^\w.\-])[\w.\-]*?(?:secret|token|passw(?:or)?d|pwd|pass|api[_\-]?key|access[_\-]?key|private[_\-]?key|"##,
            r##"auth[_\-]?(?:token|key)|authorization|credentials?|client[_\-]?secret|session[_\-]?(?:id|key)|conn(?:ection)?[_\-]?string|signing[_\-]?key|webhook[_\-]?url)"##,
            r##"(?:[_.\-][\w.\-]*)?["']?\s*(?::=|=>|=|:)\s*(?:"([^"\n]+)"|'([^'\n]+)'|([^\s,;'"#{}()\[\]]+))"##
        ))
        .unwrap(),
        bearer: Regex::new(r"(?i)\b(?:bearer|basic|token)\s+([A-Za-z0-9\-._~+/]{16,}=*)").unwrap(),
        url: Regex::new(r"(?i)\b[a-z][a-z0-9+.\-]*://[^/\s:@]+:([^/\s@]+)@").unwrap(),
        generic: Regex::new(r"[A-Za-z0-9_\-+/]{24,}={0,2}").unwrap(),
    })
}

/// Words a schema or example puts where a secret would go.
fn placeholder(v: &str) -> bool {
    let l = v.to_ascii_lowercase();
    matches!(
        l.as_str(),
        "string" | "str" | "number" | "boolean" | "bool" | "true" | "false" | "null" | "none" | "nil" | "undefined"
            | "required" | "optional" | "password" | "secret" | "token" | "xxx" | "xxxx" | "***" | "..." | "<redacted>"
            | "redacted" | "changeme" | "your_token" | "your-token" | "empty"
    ) || v.starts_with('$')
        || v.starts_with('%')
        || v.starts_with("{{")
        || v.starts_with('<')
        || v.starts_with("process.env")
        || v.starts_with("os.environ")
        || v.starts_with("env(")
        || v.chars().all(|c| c == '*' || c == 'x' || c == 'X' || c == '.')
}

/// An unquoted value that is a plain identifier (`auth: AuthConfig`,
/// `token = next_token`) is code, not a secret.
fn identifier(v: &str) -> bool {
    let mut cs = v.chars();
    matches!(cs.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        && !v.chars().any(|c| c.is_ascii_digit())
}

/// Random-looking: mixed classes, high entropy, and little of it made of
/// word-like runs (`Graphics`, `Bitmap`): identifiers are mostly words,
/// keys and base64 almost never are.
fn random_looking(s: &str) -> bool {
    let b = s.as_bytes();
    let (up, low, dig) = (
        b.iter().any(u8::is_ascii_uppercase),
        b.iter().any(u8::is_ascii_lowercase),
        b.iter().any(u8::is_ascii_digit),
    );
    if !(up && low && dig) {
        return false;
    }
    // Chars inside [A-Z]?[a-z]{2,} runs that contain a vowel.
    let mut wordy = 0usize;
    let mut i = 0;
    while i < b.len() {
        let start = i;
        if b[i].is_ascii_uppercase() {
            i += 1;
        }
        let low_start = i;
        while i < b.len() && b[i].is_ascii_lowercase() {
            i += 1;
        }
        if i - low_start >= 2 && b[low_start..i].iter().any(|c| b"aeiou".contains(c)) {
            wordy += i - start;
        }
        if i == start {
            i += 1;
        }
    }
    if wordy * 10 >= b.len() * 4 {
        return false;
    }
    let mut freq = [0u32; 256];
    for &c in b {
        freq[c as usize] += 1;
    }
    let n = b.len() as f32;
    let entropy: f32 = freq.iter().filter(|&&f| f > 0).map(|&f| {
        let p = f as f32 / n;
        -p * p.log2()
    }).sum();
    entropy >= 3.5
}

/// Char ranges of secret values in `line`, sorted and merged.
pub fn find(line: &str) -> Vec<Range<usize>> {
    let text = match line.char_indices().nth(MAX_SCAN) {
        Some((i, _)) => &line[..i],
        None => line,
    };
    // Cheap reject: no secret is shorter than this.
    if text.len() < 6 {
        return Vec::new();
    }
    let n = nets();
    let mut bytes: Vec<Range<usize>> = Vec::new();
    for m in n.known.find_iter(text) {
        bytes.push(m.range());
    }
    for c in n.keyed.captures_iter(text) {
        let (m, quoted) = match (c.get(1).or(c.get(2)), c.get(3)) {
            (Some(q), _) => (q, true),
            (None, Some(u)) => (u, false),
            _ => continue,
        };
        let v = m.as_str().trim();
        if v.len() < 4 || placeholder(v) || (!quoted && identifier(v)) {
            continue;
        }
        // Short pure numbers are ports, sizes, counts.
        if v.len() < 8 && v.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        bytes.push(m.range());
    }
    for c in n.bearer.captures_iter(text) {
        if let Some(m) = c.get(1) {
            bytes.push(m.range());
        }
    }
    for c in n.url.captures_iter(text) {
        if let Some(m) = c.get(1) {
            if !placeholder(m.as_str()) {
                bytes.push(m.range());
            }
        }
    }
    for m in n.generic.find_iter(text) {
        // Skip path pieces (a/b/c) and parts of longer dotted names.
        let s = m.as_str();
        let before = text[..m.start()].chars().next_back();
        let after = text[m.end()..].chars().next();
        let in_path = s.matches('/').count() > 2 || matches!(before, Some('/' | '\\' | '.')) || matches!(after, Some('\\'));
        if !in_path && random_looking(s) {
            bytes.push(m.range());
        }
    }
    if bytes.is_empty() {
        return Vec::new();
    }
    bytes.sort_by_key(|r| r.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for r in bytes {
        match merged.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => merged.push(r),
        }
    }
    // Byte offsets -> char offsets.
    let ascii = text.is_ascii();
    merged
        .into_iter()
        .map(|r| if ascii { r } else { text[..r.start].chars().count()..text[..r.end].chars().count() })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::find;

    fn masked(line: &str) -> Vec<String> {
        let chars: Vec<char> = line.chars().collect();
        find(line).into_iter().map(|r| chars[r].iter().collect()).collect()
    }

    #[test]
    fn known_formats() {
        assert_eq!(masked("export GH=ghp_aB3dE5fG7hJ9kL1mN3pQ5rS7tU9vW1xY3zA5"), ["ghp_aB3dE5fG7hJ9kL1mN3pQ5rS7tU9vW1xY3zA5"]);
        assert_eq!(masked("key: sk-ant-api03-abcDEF123456ghiJKL789012"), ["sk-ant-api03-abcDEF123456ghiJKL789012"]);
        assert_eq!(masked("aws AKIAIOSFODNN7EXAMPLE here"), ["AKIAIOSFODNN7EXAMPLE"]);
        assert_eq!(masked("Authorization: Bearer abc123DEF456ghi789JKL"), ["abc123DEF456ghi789JKL"]);
        assert_eq!(masked("postgres://admin:hunter2@db.local/app"), ["hunter2"]);
    }

    #[test]
    fn keyed_values_any_syntax() {
        assert_eq!(masked("DB_PASSWORD=hunter2"), ["hunter2"]);
        assert_eq!(masked(r#"  "client_secret": "s3cr3t-value","#), ["s3cr3t-value"]);
        assert_eq!(masked("api_key = 'abcd1234'"), ["abcd1234"]);
        assert_eq!(masked("password: correct horse battery"), Vec::<String>::new()); // unquoted words: first word is an identifier
        assert_eq!(masked(r#"password: "correct horse battery""#), ["correct horse battery"]);
    }

    #[test]
    fn leaves_code_and_prose_alone() {
        for line in [
            "let token = self.next_token();",
            "auth: AuthConfig,",
            "max_tokens = 4096",
            "tokenizer = \"bpe\"",
            "author = \"Vivi\"",
            r#"windows = { version = "0.61", features = ["Win32_Graphics_DirectWrite_Common"] }"#,
            "commit 3f9a1c2b7d4e5f60718293a4b5c6d7e8f9012345",
            "C:\\Users\\Vivi\\AppData\\Local\\Programs\\Notepad\\notepad-rs.exe",
            "\"password\": \"string\"",
            "TOKEN=${GITHUB_TOKEN}",
            "The quick brown fox jumps over the lazy dog again and again",
        ] {
            assert!(find(line).is_empty(), "{line}");
        }
    }

    #[test]
    fn generic_random_strings() {
        assert_eq!(masked("x = Zq8vN2kLp4Rt7Yw1Hs9Dm3Bc6Fg0"), ["Zq8vN2kLp4Rt7Yw1Hs9Dm3Bc6Fg0"]);
        // PEM body lines are random base64.
        assert_eq!(masked("MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7"), ["MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7"]);
    }

    #[test]
    fn char_offsets_with_unicode() {
        let line = "café → DB_PASSWORD=hunter2";
        let r = &find(line)[0];
        let chars: Vec<char> = line.chars().collect();
        assert_eq!(chars[r.clone()].iter().collect::<String>(), "hunter2");
    }
}
