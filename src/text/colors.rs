//! Color literals (`#f80`, `#ff8800cc`, `rgb(255 136 0)`, `rgba(…, .5)`)
//! for the editor's inline swatches. Only in languages where `#hex` is a
//! color and not an issue number or a comment.

use std::sync::OnceLock;

use regex::Regex;

/// Languages that get swatches.
pub fn wanted(lang_id: &str) -> bool {
    matches!(lang_id, "css" | "json" | "toml" | "yaml" | "ini" | "html" | "xml")
}

/// (char offset of the literal, 0xRRGGBB, alpha 0..1) for each literal.
pub fn find(text: &str) -> Vec<(usize, u32, f32)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)#([0-9a-f]{8}|[0-9a-f]{6}|[0-9a-f]{3,4})\b|\brgba?\(\s*(\d{1,3})\s*[, ]\s*(\d{1,3})\s*[, ]\s*(\d{1,3})\s*(?:[,/]\s*([0-9.]+%?)\s*)?\)").unwrap()
    });
    let mut out = Vec::new();
    for c in re.captures_iter(text) {
        let m = c.get(0).unwrap();
        // `#` glued to a word is an anchor / id fragment, not a color.
        if m.as_str().starts_with('#') && text[..m.start()].chars().next_back().is_some_and(|p| p.is_alphanumeric() || p == '&' || p == '_') {
            continue;
        }
        let color = if let Some(h) = c.get(1) {
            let h = h.as_str();
            let n = |s: &str| u32::from_str_radix(s, 16).unwrap_or(0);
            let dup = |s: &str| n(s) * 17;
            match h.len() {
                3 => Some(((dup(&h[0..1]) << 16) | (dup(&h[1..2]) << 8) | dup(&h[2..3]), 1.0)),
                4 => Some(((dup(&h[0..1]) << 16) | (dup(&h[1..2]) << 8) | dup(&h[2..3]), dup(&h[3..4]) as f32 / 255.0)),
                6 => Some((n(h), 1.0)),
                8 => Some((n(&h[0..6]), n(&h[6..8]) as f32 / 255.0)),
                _ => None,
            }
        } else {
            let ch = |i: usize| c.get(i).and_then(|v| v.as_str().parse::<u32>().ok()).filter(|v| *v <= 255);
            match (ch(2), ch(3), ch(4)) {
                (Some(r), Some(g), Some(b)) => {
                    let a = c
                        .get(5)
                        .and_then(|a| {
                            let s = a.as_str();
                            match s.strip_suffix('%') {
                                Some(p) => p.parse::<f32>().ok().map(|p| p / 100.0),
                                None => s.parse::<f32>().ok(),
                            }
                        })
                        .unwrap_or(1.0)
                        .clamp(0.0, 1.0);
                    Some(((r << 16) | (g << 8) | b, a))
                }
                _ => None,
            }
        };
        if let Some((rgb, a)) = color {
            out.push((text[..m.start()].chars().count(), rgb, a));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_hex_and_rgb() {
        let v = find("a { color: #f80; background: #ff8800cc; border: rgb(1, 2, 3); x: rgba(255 0 0 / 50%) }");
        assert_eq!(v.len(), 4);
        assert_eq!(v[0], (11, 0xFF8800, 1.0));
        assert_eq!(v[1].1, 0xFF8800);
        assert!((v[1].2 - 0.8).abs() < 0.01);
        assert_eq!(v[2].1, 0x010203);
        assert_eq!((v[3].1, v[3].2), (0xFF0000, 0.5));
    }

    #[test]
    fn skips_non_colors() {
        assert!(find("see page#ff8800 and &#123; and #12345 and #ggg").is_empty());
        assert_eq!(find("\"accent\": \"#abc\"").len(), 1);
    }
}
