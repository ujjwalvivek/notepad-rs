//! JSON format / minify as one validating pass over the tokens: keeps
//! key order, number spelling and string escapes exactly as written.

/// Where and why the input isn't valid JSON (char offset).
#[derive(Debug, PartialEq)]
pub struct JsonError {
    pub offset: usize,
    pub message: &'static str,
}

#[derive(Clone, Copy, PartialEq)]
enum Expect {
    /// A value (start of document, after `:` or `,` in an array, after `[`).
    Value,
    /// A key or `}` right after `{`.
    KeyOrClose,
    /// A key after `,` in an object.
    Key,
    Colon,
    /// `,` or the closing bracket.
    CommaOrClose,
    Done,
}

/// Pretty-print with `indent` per level (`None` = minify).
pub fn reformat(src: &str, indent: Option<&str>) -> Result<String, JsonError> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len() + src.len() / 4);
    let mut stack: Vec<char> = Vec::new();
    let mut expect = Expect::Value;
    let mut i = 0;
    let err = |offset, message| Err(JsonError { offset, message });
    let newline = |out: &mut String, depth: usize| {
        if let Some(ind) = indent {
            out.push('\n');
            for _ in 0..depth {
                out.push_str(ind);
            }
        }
    };
    // Strip a BOM; whitespace between tokens is dropped.
    if chars.first() == Some(&'\u{feff}') {
        i = 1;
    }
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '{' | '[' => {
                if expect != Expect::Value {
                    return err(i, "unexpected bracket");
                }
                // Empty containers stay on one line.
                let close = if c == '{' { '}' } else { ']' };
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if chars.get(j) == Some(&close) {
                    out.push(c);
                    out.push(close);
                    i = j + 1;
                    expect = if stack.is_empty() { Expect::Done } else { Expect::CommaOrClose };
                    continue;
                }
                out.push(c);
                stack.push(c);
                newline(&mut out, stack.len());
                expect = if c == '{' { Expect::KeyOrClose } else { Expect::Value };
                i += 1;
            }
            '}' | ']' => {
                let open = if c == '}' { '{' } else { '[' };
                if stack.last() != Some(&open) || !matches!(expect, Expect::CommaOrClose | Expect::KeyOrClose) {
                    return err(i, "unexpected closing bracket");
                }
                stack.pop();
                newline(&mut out, stack.len());
                out.push(c);
                expect = if stack.is_empty() { Expect::Done } else { Expect::CommaOrClose };
                i += 1;
            }
            ',' => {
                if expect != Expect::CommaOrClose {
                    return err(i, "unexpected comma");
                }
                out.push(',');
                newline(&mut out, stack.len());
                expect = if stack.last() == Some(&'{') { Expect::Key } else { Expect::Value };
                i += 1;
            }
            ':' => {
                if expect != Expect::Colon {
                    return err(i, "unexpected colon");
                }
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                expect = Expect::Value;
                i += 1;
            }
            '"' => {
                let is_key = matches!(expect, Expect::Key | Expect::KeyOrClose);
                if !is_key && expect != Expect::Value {
                    return err(i, "unexpected string");
                }
                let start = i;
                out.push('"');
                i += 1;
                loop {
                    let Some(&ch) = chars.get(i) else { return err(start, "unterminated string") };
                    out.push(ch);
                    i += 1;
                    match ch {
                        '\\' => {
                            let Some(&e) = chars.get(i) else { return err(start, "unterminated string") };
                            out.push(e);
                            i += 1;
                        }
                        '"' => break,
                        '\n' => return err(i - 1, "newline inside a string"),
                        _ => {}
                    }
                }
                expect = if is_key {
                    Expect::Colon
                } else if stack.is_empty() {
                    Expect::Done
                } else {
                    Expect::CommaOrClose
                };
            }
            _ => {
                if expect != Expect::Value {
                    return err(i, if expect == Expect::Done { "text after the end of the document" } else { "unexpected value" });
                }
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '-' | '+' | '.')) {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                let number = !word.is_empty() && word.parse::<f64>().is_ok() && !word.starts_with('+') && !word.ends_with('.');
                if !(number || matches!(word.as_str(), "true" | "false" | "null")) {
                    return err(start, "not a JSON value");
                }
                out.push_str(&word);
                expect = if stack.is_empty() { Expect::Done } else { Expect::CommaOrClose };
            }
        }
    }
    if !stack.is_empty() {
        return err(chars.len(), "unclosed bracket");
    }
    if expect != Expect::Done {
        return err(chars.len(), "empty document");
    }
    if indent.is_some() {
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_keeps_spelling() {
        let src = r#"{"b":1.50,"a":[true,null,"x\"y"],"e":{},"f":[]}"#;
        let out = reformat(src, Some("  ")).unwrap();
        assert_eq!(out, "{\n  \"b\": 1.50,\n  \"a\": [\n    true,\n    null,\n    \"x\\\"y\"\n  ],\n  \"e\": {},\n  \"f\": []\n}\n");
        assert_eq!(reformat(&out, None).unwrap(), src);
    }

    #[test]
    fn reports_errors_with_offsets() {
        assert_eq!(reformat(r#"{"a" 1}"#, None).unwrap_err().offset, 5);
        assert_eq!(reformat(r#"[1,]"#, None).unwrap_err().message, "unexpected closing bracket");
        assert_eq!(reformat(r#"{"a":tru}"#, None).unwrap_err().message, "not a JSON value");
        assert!(reformat("[1] 2", None).is_err());
        assert!(reformat("[1", None).is_err());
        assert!(reformat("", None).is_err());
    }
}
