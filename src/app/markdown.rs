//! Markdown preview: a small block + inline renderer (headings, paragraphs,
//! lists, fenced code, quotes, rules; bold / italic / code / links). Laid
//! out once per text version and width; scrolls with the editor.

use windows::core::HSTRING;
use windows::Win32::Graphics::DirectWrite::*;

use crate::gfx::{utf16, Font, Gfx, Rect};
use crate::ui::theme::Theme;

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Heading(u8),
    Para,
    Bullet(String, usize),
    Code,
    Quote,
    Rule,
    /// Image source (path or URL) and alt text.
    Image(String, String),
    /// Rows of cells; the first row is the header when a --- row followed it.
    Table(Vec<Vec<String>>, bool),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Style {
    Bold,
    Italic,
    Code,
    Link,
}

struct Laid {
    kind: Kind,
    layout: Option<IDWriteTextLayout>,
    top: f32,
    height: f32,
    indent: f32,
    /// Resolved local image and its drawn width.
    image: Option<(std::path::PathBuf, f32)>,
    table: Option<TableLaid>,
    /// Link ranges (UTF-16) that get a hand-drawn underline.
    links: Vec<(u32, u32, String)>,
    /// Source of a code block (copy button).
    code: Option<String>,
}

struct TableLaid {
    cols: Vec<f32>,
    rows: Vec<(f32, Vec<(IDWriteTextLayout, Vec<(u32, u32, String)>)>)>,
    header: bool,
}

pub struct Cache {
    key: (u64, u64, u32, u8, u64),
    blocks: Vec<Laid>,
    total_h: f32,
}

fn parse(text: &str) -> Vec<(Kind, String)> {
    let mut out: Vec<(Kind, String)> = Vec::new();
    let mut para = String::new();
    let mut in_code = false;
    let mut code = String::new();
    let flush = |para: &mut String, out: &mut Vec<(Kind, String)>| {
        if !para.trim().is_empty() {
            out.push((Kind::Para, para.trim().to_string()));
        }
        para.clear();
    };
    for line in text.lines() {
        let t = line.trim_end();
        if t.trim_start().starts_with("```") {
            if in_code {
                out.push((Kind::Code, code.trim_end_matches('\n').to_string()));
                code.clear();
            } else {
                flush(&mut para, &mut out);
            }
            in_code = !in_code;
            continue;
        }
        if in_code {
            code.push_str(line);
            code.push('\n');
            continue;
        }
        let trimmed = t.trim_start();
        let indent = t.len() - trimmed.len();
        if trimmed.is_empty() {
            flush(&mut para, &mut out);
            continue;
        }
        // Tables: consecutive | rows form one block; a --- row marks the header.
        if trimmed.starts_with('|') {
            flush(&mut para, &mut out);
            let cells: Vec<String> = trimmed.trim_matches('|').split('|').map(|c| c.trim().to_string()).collect();
            let is_sep = cells.iter().all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':' | ' ')));
            match out.last_mut() {
                Some((Kind::Table(rows, header), _)) if is_sep => *header = rows.len() == 1,
                Some((Kind::Table(rows, _), _)) => rows.push(cells),
                _ if is_sep => {}
                _ => out.push((Kind::Table(vec![cells], false), String::new())),
            }
            continue;
        }
        // Indented continuation of a list item.
        if indent >= 2 && para.is_empty() {
            if let Some((Kind::Bullet(..), text)) = out.last_mut() {
                let is_item = ["- ", "* ", "+ "].iter().any(|b| trimmed.starts_with(*b)) || trimmed.find(". ").map(|i| i > 0 && i <= 3 && trimmed[..i].chars().all(|c| c.is_ascii_digit())).unwrap_or(false);
                if !is_item {
                    text.push(' ');
                    text.push_str(trimmed);
                    continue;
                }
            }
        }
        // <h1>..</h6> written as HTML (common in READMEs).
        if trimmed.len() > 3 && trimmed.starts_with("<h") && trimmed.as_bytes()[2].is_ascii_digit() && trimmed.as_bytes()[2] != b'0' && trimmed.as_bytes()[2] <= b'6' {
            flush(&mut para, &mut out);
            out.push((Kind::Heading(trimmed.as_bytes()[2] - b'0'), trimmed.to_string()));
            continue;
        }
        // An image on its own line: ![alt](src) or <img src="...">.
        if let Some(img) = image_of(trimmed) {
            flush(&mut para, &mut out);
            out.push((img, String::new()));
            continue;
        }
        let hashes = trimmed.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ') {
            flush(&mut para, &mut out);
            out.push((Kind::Heading(hashes as u8), trimmed[hashes..].trim().trim_end_matches('#').trim().to_string()));
            continue;
        }
        if matches!(trimmed, "---" | "***" | "___") || (trimmed.len() >= 3 && trimmed.chars().all(|c| c == '-')) {
            flush(&mut para, &mut out);
            out.push((Kind::Rule, String::new()));
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("> ").or(trimmed.strip_prefix('>').filter(|r| r.is_empty())) {
            flush(&mut para, &mut out);
            match out.last_mut() {
                Some((Kind::Quote, q)) => {
                    q.push(' ');
                    q.push_str(rest);
                }
                _ => out.push((Kind::Quote, rest.to_string())),
            }
            continue;
        }
        let bullet = ["- ", "* ", "+ "].iter().find(|b| trimmed.starts_with(**b));
        let ordered = trimmed.find(". ").filter(|i| *i > 0 && *i <= 3 && trimmed[..*i].chars().all(|c| c.is_ascii_digit()));
        if let Some(b) = bullet {
            flush(&mut para, &mut out);
            let rest = &trimmed[b.len()..];
            let (marker, rest) = if let Some(r) = rest.strip_prefix("[ ] ") {
                ("☐".to_string(), r)
            } else if let Some(r) = rest.strip_prefix("[x] ").or(rest.strip_prefix("[X] ")) {
                ("☑".to_string(), r)
            } else {
                ("•".to_string(), rest)
            };
            out.push((Kind::Bullet(marker, indent / 2), rest.to_string()));
            continue;
        }
        if let Some(i) = ordered {
            flush(&mut para, &mut out);
            out.push((Kind::Bullet(format!("{}.", &trimmed[..i]), indent / 2), trimmed[i + 2..].to_string()));
            continue;
        }
        if !para.is_empty() {
            para.push(' ');
        }
        para.push_str(trimmed);
    }
    if in_code {
        out.push((Kind::Code, code.trim_end_matches('\n').to_string()));
    }
    flush(&mut para, &mut out);
    out
}

/// `![alt](src "title")` filling the line, or a line containing `<img src=…>`.
fn image_of(line: &str) -> Option<Kind> {
    if let Some(rest) = line.strip_prefix("![") {
        let close = rest.find("](")?;
        if !line.ends_with(')') {
            return None;
        }
        let alt = rest[..close].to_string();
        let target = rest[close + 2..rest.len() - 1].trim();
        let src = target.split_whitespace().next().unwrap_or("").trim_matches(['<', '>']).to_string();
        return Some(Kind::Image(src, alt));
    }
    let at = line.find("<img")?;
    let tag = &line[at..line[at..].find('>').map(|e| at + e + 1).unwrap_or(line.len())];
    let attr = |name: &str| -> Option<String> {
        let i = tag.find(&format!("{name}="))? + name.len() + 1;
        let q = tag[i..].chars().next()?;
        if q == '"' || q == '\'' {
            let end = tag[i + 1..].find(q)?;
            Some(tag[i + 1..i + 1 + end].to_string())
        } else {
            Some(tag[i..].split([' ', '>']).next()?.to_string())
        }
    };
    Some(Kind::Image(attr("src")?, attr("alt").unwrap_or_default()))
}

/// Strip inline markup; return plain text + styled UTF-16 ranges.
fn inline(src: &str) -> (String, Vec<(u32, u32, Style)>) {
    let (plain, spans, _) = inline_full(src);
    (plain, spans)
}

/// Like `inline`, plus each link's target (in the order of its Link spans).
fn inline_full(src: &str) -> (String, Vec<(u32, u32, Style)>, Vec<String>) {
    let mut urls = Vec::new();
    let chars: Vec<char> = src.chars().collect();
    let mut out = String::new();
    let mut spans = Vec::new();
    let u16len = |s: &str| s.encode_utf16().count() as u32;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let rest: String = chars[i..].iter().collect();
        // Inline HTML tags (<b>, <br>, <p align=…>, <img …>) are dropped.
        if c == '<' && rest.chars().nth(1).map(|n| n.is_ascii_alphabetic() || n == '/').unwrap_or(false) {
            if let Some(end) = rest.find('>') {
                i += rest[..=end].chars().count();
                continue;
            }
        }
        // `code`
        if c == '`' {
            if let Some(end) = rest[1..].find('`') {
                let inner = &rest[1..1 + end];
                let start = u16len(&out);
                out.push_str(inner);
                spans.push((start, u16len(inner), Style::Code));
                i += inner.chars().count() + 2;
                continue;
            }
        }
        // **bold** / __bold__
        let mut matched = false;
        for delim in ["**", "__"] {
            if rest.starts_with(delim) {
                if let Some(end) = rest[2..].find(delim).filter(|e| *e > 0) {
                    let inner = &rest[2..2 + end];
                    let (plain, inner_spans, inner_urls) = inline_full(inner);
                    urls.extend(inner_urls);
                    let start = u16len(&out);
                    out.push_str(&plain);
                    spans.push((start, u16len(&plain), Style::Bold));
                    spans.extend(inner_spans.into_iter().map(|(s, l, st)| (s + start, l, st)));
                    i += inner.chars().count() + 4;
                    matched = true;
                    break;
                }
            }
        }
        if matched {
            continue;
        }
        if !rest.starts_with("**") && !rest.starts_with("__") && (c == '*' || c == '_') {
            if let Some(end) = rest[1..].find(c).filter(|e| *e > 0) {
                let inner = &rest[1..1 + end];
                if !inner.starts_with(' ') {
                    let start = u16len(&out);
                    out.push_str(inner);
                    spans.push((start, u16len(inner), Style::Italic));
                    i += inner.chars().count() + 2;
                    continue;
                }
            }
        }
        // [text](url) and ![alt](src)
        let link_start = if c == '[' { Some(0) } else if c == '!' && rest.starts_with("![") { Some(1) } else { None };
        if let Some(off) = link_start {
            if let Some(close) = rest.find("](") {
                if let Some(end) = rest[close..].find(')') {
                    let label = &rest[off + 1..close];
                    let start = u16len(&out);
                    out.push_str(label);
                    spans.push((start, u16len(label), Style::Link));
                    let target = &rest[close + 2..close + end];
                    urls.push(target.split_whitespace().next().unwrap_or("").trim_matches(['<', '>']).to_string());
                    i += rest[..close + end + 1].chars().count();
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    (out, spans, urls)
}

fn range(start: u32, len: u32) -> DWRITE_TEXT_RANGE {
    DWRITE_TEXT_RANGE { startPosition: start, length: len }
}

/// Links: ink text with a hand-drawn accent underline (not the browser look).
fn underline_links(gfx: &Gfx, theme: &Theme, layout: &IDWriteTextLayout, links: &[(u32, u32, String)], x: f32, y: f32, out: &mut Vec<(Rect, String)>) {
    for (start, len, url) in links {
        let mut buf = [DWRITE_HIT_TEST_METRICS::default(); 8];
        let mut count = 0u32;
        unsafe {
            if layout.HitTestTextRange(*start, *len, 0.0, 0.0, Some(&mut buf), &mut count).is_err() {
                continue;
            }
        }
        for m in buf.iter().take(count as usize) {
            let base = y + m.top + m.height - 1.5;
            gfx.sketch_line(x + m.left, x + m.left + m.width, base, theme.accent.alpha(0.65), 1.2, *start + m.top as u32);
            out.push((Rect::new(x + m.left, y + m.top, m.width, m.height), url.clone()));
        }
    }
}

/// One inline-styled, wrapped text run (table cells).
fn styled(gfx: &Gfx, theme: &Theme, src: &str, width: f32, bold: bool) -> (IDWriteTextLayout, Vec<(u32, u32, String)>, f32) {
    let (plain, spans, urls) = inline_full(src);
    let mut urls = urls.into_iter();
    let u = utf16(&plain);
    let n = (u.len() as u32).max(1);
    let layout = gfx.layout(&u, Font::Ui, width.max(20.0), true);
    let mono = HSTRING::from("Cascadia Mono");
    unsafe {
        let _ = layout.SetFontSize(13.0, range(0, n));
        if bold {
            let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT_SEMI_BOLD, range(0, n));
        }
        for (s, l, st) in &spans {
            let r = range(*s, *l);
            match st {
                Style::Bold => {
                    let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT_SEMI_BOLD, r);
                }
                Style::Italic => {
                    let _ = layout.SetFontStyle(DWRITE_FONT_STYLE_ITALIC, r);
                }
                Style::Code => {
                    let _ = layout.SetFontFamilyName(&mono, r);
                    let _ = layout.SetFontSize(12.0, r);
                }
                Style::Link => {}
            }
        }
    }
    gfx.set_color(&layout, 0, n, if bold { theme.text } else { theme.editor_fg });
    let mut links = Vec::new();
    for (s, l, st) in &spans {
        match st {
            Style::Code => gfx.set_color(&layout, *s, *l, theme.token(crate::text::syntax::Token::String)),
            Style::Link => {
                gfx.set_color(&layout, *s, *l, theme.text);
                links.push((*s, *l, urls.next().unwrap_or_default()));
            }
            _ => {}
        }
    }
    let mut m = DWRITE_TEXT_METRICS::default();
    unsafe {
        let _ = layout.GetMetrics(&mut m);
    }
    (layout, links, m.height)
}

/// Columns sized to content, shrunk proportionally to fit `width`.
fn layout_table(gfx: &Gfx, theme: &Theme, rows: &[Vec<String>], header: bool, width: f32) -> TableLaid {
    let ncols = rows.iter().map(|r| r.len()).max().unwrap_or(0).max(1);
    // Natural width (whole cell on one line) and minimum width (its longest
    // word): columns never break inside a word; spare room is shared out.
    let mut natural = vec![40.0f32; ncols];
    let mut minimum = vec![32.0f32; ncols];
    for row in rows {
        for (c, cell) in row.iter().enumerate() {
            let (plain, _) = inline(cell);
            natural[c] = natural[c].max(gfx.measure(&plain, Font::Ui) * 1.1 + 18.0);
            let longest = plain.split_whitespace().map(|w| gfx.measure(w, Font::Ui) * 1.1 + 18.0).fold(0.0f32, f32::max);
            minimum[c] = minimum[c].max(longest.min(220.0));
        }
    }
    let (sum_nat, sum_min): (f32, f32) = (natural.iter().sum(), minimum.iter().sum());
    let cols: Vec<f32> = if sum_nat <= width {
        natural
    } else if sum_min >= width {
        minimum
    } else {
        let k = (width - sum_min) / (sum_nat - sum_min).max(1.0);
        natural.iter().zip(&minimum).map(|(n, m)| m + (n - m) * k).collect()
    };
    let laid = rows
        .iter()
        .enumerate()
        .map(|(ri, row)| {
            let bold = header && ri == 0;
            let mut h = 0.0f32;
            let cells: Vec<(IDWriteTextLayout, Vec<(u32, u32, String)>)> = (0..ncols)
                .map(|c| {
                    let (l, links, ch) = styled(gfx, theme, row.get(c).map(String::as_str).unwrap_or(""), cols[c] - 16.0, bold);
                    h = h.max(ch);
                    (l, links)
                })
                .collect();
            (h + 10.0, cells)
        })
        .collect();
    TableLaid { cols, rows: laid, header }
}

impl Cache {
    pub fn build(gfx: &Gfx, theme: &Theme, text: &str, width: f32, doc: u64, version: u64, base: Option<&std::path::Path>) -> Cache {
        // The document is part of the key: every freshly opened file starts
        // at version 1, so version alone would reuse another file's preview.
        let key = (doc, version, width.to_bits(), theme.name as u8, gfx.generation());
        let mono = HSTRING::from("Cascadia Mono");
        let mut blocks = Vec::new();
        let mut y = 0.0f32;
        for (kind, src) in parse(text) {
            let (indent, margin_top, margin_bottom) = match &kind {
                Kind::Heading(l) => (0.0, if *l <= 2 { 18.0 } else { 12.0 }, if *l <= 2 { 10.0 } else { 6.0 }),
                Kind::Bullet(_, d) => (20.0 + *d as f32 * 18.0, 0.0, 4.0),
                Kind::Code => (12.0, 4.0, 12.0),
                Kind::Quote => (16.0, 2.0, 10.0),
                Kind::Rule => (0.0, 8.0, 14.0),
                Kind::Para => (0.0, 0.0, 10.0),
                Kind::Image(..) => (0.0, 4.0, 12.0),
                Kind::Table(..) => (0.0, 4.0, 14.0),
            };
            y += margin_top;
            if let Kind::Table(rows, header) = &kind {
                let t = layout_table(gfx, theme, rows, *header, width);
                let height: f32 = t.rows.iter().map(|r| r.0).sum();
                blocks.push(Laid { kind: kind.clone(), layout: None, top: y, height, indent, image: None, table: Some(t), links: Vec::new(), code: None });
                y += height + margin_bottom;
                continue;
            }
            if let Kind::Image(src, alt) = &kind {
                // Local files only: the editor never touches the network.
                let local = !src.contains("://");
                let path = base.filter(|_| local).map(|b| b.join(src.replace('/', "\\")));
                if let Some((p, (w, h))) = path.as_ref().and_then(|p| gfx.image_size(p).map(|s| (p.clone(), s))) {
                    let dw = w.min(width);
                    let dh = (h * dw / w).min(900.0);
                    let dw = w * dh / h;
                    blocks.push(Laid { kind: kind.clone(), layout: None, top: y, height: dh, indent, image: Some((p, dw)), table: None, links: Vec::new(), code: None });
                    y += dh + margin_bottom;
                    continue;
                }
                // Not found / remote: fall back to the alt text as a link.
                let label = if alt.is_empty() { src.clone() } else { alt.clone() };
                let u = utf16(&label);
                let layout = gfx.layout(&u, Font::Ui, width, true);
                let n = u.len().max(1) as u32;
                gfx.set_color(&layout, 0, n, theme.text);
                unsafe {
                    let _ = layout.SetFontSize(13.5, range(0, n));
                }
                blocks.push(Laid { kind: Kind::Para, layout: Some(layout), top: y, height: 20.0, indent, image: None, table: None, links: vec![(0, n, src.clone())], code: None });
                y += 20.0 + margin_bottom;
                continue;
            }
            if kind == Kind::Rule {
                blocks.push(Laid { kind, layout: None, top: y, height: 1.0, indent, image: None, table: None, links: Vec::new(), code: None });
                y += 1.0 + margin_bottom;
                continue;
            }
            let (plain, spans, urls) = if kind == Kind::Code { (src.clone(), Vec::new(), Vec::new()) } else { inline_full(&src) };
            let mut urls = urls.into_iter();
            if plain.trim().is_empty() && kind != Kind::Code {
                y -= margin_top;
                continue;
            }
            let u = utf16(&plain);
            let n = u.len() as u32;
            let w = (width - indent - if kind == Kind::Code { 12.0 } else { 0.0 }).max(40.0);
            let layout = gfx.layout(&u, Font::Ui, w, true);
            let size = match &kind {
                Kind::Heading(1) => 24.0,
                Kind::Heading(2) => 19.0,
                Kind::Heading(3) => 16.0,
                Kind::Heading(_) => 14.0,
                Kind::Code => 12.5,
                _ => 13.5,
            };
            unsafe {
                let all = range(0, n.max(1));
                let _ = layout.SetFontSize(size, all);
                if let Kind::Heading(_) = kind {
                    let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT_SEMI_BOLD, all);
                }
                if kind == Kind::Code {
                    let _ = layout.SetFontFamilyName(&mono, all);
                }
                if kind == Kind::Quote {
                    let _ = layout.SetFontStyle(DWRITE_FONT_STYLE_ITALIC, all);
                }
            }
            let base = match &kind {
                Kind::Heading(_) => theme.text,
                Kind::Quote => theme.text_muted,
                Kind::Code => theme.token(crate::text::syntax::Token::String),
                _ => theme.editor_fg,
            };
            gfx.set_color(&layout, 0, n.max(1), base);
            let mut links = Vec::new();
            for (s, l, style) in spans {
                let r = range(s, l);
                unsafe {
                    match style {
                        Style::Bold => {
                            let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT_SEMI_BOLD, r);
                        }
                        Style::Italic => {
                            let _ = layout.SetFontStyle(DWRITE_FONT_STYLE_ITALIC, r);
                        }
                        Style::Code => {
                            let _ = layout.SetFontFamilyName(&mono, r);
                            let _ = layout.SetFontSize(size * 0.92, r);
                        }
                        Style::Link => {}
                    }
                }
                match style {
                    Style::Code => gfx.set_color(&layout, s, l, theme.token(crate::text::syntax::Token::String)),
                    Style::Link => {
                        gfx.set_color(&layout, s, l, theme.text);
                        links.push((s, l, urls.next().unwrap_or_default()));
                    }
                    _ => {}
                }
            }
            let mut m = DWRITE_TEXT_METRICS::default();
            unsafe {
                let _ = layout.GetMetrics(&mut m);
            }
            let pad = if kind == Kind::Code { 20.0 } else { 0.0 };
            let height = m.height + pad;
            let code = (kind == Kind::Code).then(|| src.clone());
            blocks.push(Laid { kind, layout: Some(layout), top: y, height, indent, image: None, table: None, links, code });
            y += height + margin_bottom;
        }
        Cache { key, blocks, total_h: y + 40.0 }
    }

    pub fn valid(&self, gfx: &Gfx, theme: &Theme, width: f32, doc: u64, version: u64) -> bool {
        self.key == (doc, version, width.to_bits(), theme.name as u8, gfx.generation())
    }

    /// Code blocks: (top, height, source), in content coordinates.
    pub fn code_blocks(&self) -> Vec<(f32, f32, String)> {
        self.blocks.iter().filter_map(|b| b.code.clone().map(|c| (b.top, b.height, c))).collect()
    }

    pub fn total_height(&self) -> f32 {
        self.total_h
    }

    /// Paint; returns the visible links (rect, target) for click handling.
    pub fn paint(&self, gfx: &Gfx, theme: &Theme, r: Rect, scroll: f32) -> Vec<(Rect, String)> {
        let mut link_rects = Vec::new();
        let x0 = r.x + 28.0;
        let y0 = r.y + 20.0 - scroll;
        gfx.push_clip(r);
        for b in &self.blocks {
            let y = y0 + b.top;
            if y > r.bottom() || y + b.height < r.y {
                continue;
            }
            let x = x0 + b.indent;
            match &b.kind {
                Kind::Rule => gfx.fill(Rect::new(x0, y, r.w - 56.0, 1.0), theme.border_strong),
                Kind::Code => {
                    let cr = Rect::new(x0, y - 4.0, r.w - 56.0, b.height + 4.0);
                    gfx.fill(cr, theme.hover);
                    gfx.sketch_rect(cr, theme.border_strong, 1.0, 301 + (b.top as u32 % 97));
                }
                Kind::Quote => gfx.fill(Rect::new(x0, y, 3.0, b.height), theme.border_strong),
                Kind::Table(..) => {
                    if let Some(tb) = &b.table {
                        let total_w: f32 = tb.cols.iter().sum();
                        let mut ry = y;
                        for (ri, (rh, cells)) in tb.rows.iter().enumerate() {
                            if ri == 0 && tb.header {
                                gfx.fill(Rect::new(x0, ry, total_w, *rh), theme.hover);
                            }
                            gfx.fill(Rect::new(x0, ry, total_w, 1.0), theme.border_strong);
                            let mut cx = x0;
                            for (ci, (cell, links)) in cells.iter().enumerate() {
                                gfx.draw_layout(cell, cx + 8.0, ry + 5.0, theme.editor_fg);
                                underline_links(gfx, theme, cell, links, cx + 8.0, ry + 5.0, &mut link_rects);
                                cx += tb.cols.get(ci).copied().unwrap_or(0.0);
                            }
                            ry += rh;
                        }
                        gfx.fill(Rect::new(x0, ry, total_w, 1.0), theme.border_strong);
                        let mut cx = x0;
                        for w in std::iter::once(&0.0).chain(tb.cols.iter()) {
                            cx += w;
                            gfx.fill(Rect::new(cx.min(x0 + total_w - 1.0), y, 1.0, ry - y), theme.border_strong);
                        }
                    }
                }
                Kind::Image(..) => {
                    if let Some((p, w)) = &b.image {
                        gfx.draw_image(p, Rect::new(x0, y, *w, b.height));
                    }
                }
                Kind::Bullet(marker, _) => {
                    gfx.text(marker, Font::Ui, Rect::new(x - 18.0, y, 16.0, 22.0), theme.text_muted, crate::gfx::Align::Right);
                }
                _ => {}
            }
            if let Some(layout) = &b.layout {
                let pad = if b.kind == Kind::Code { 10.0 } else { 0.0 };
                let lx = x + pad - if b.kind == Kind::Code { 2.0 } else { 0.0 };
                gfx.draw_layout(layout, lx, y + pad / 2.0, theme.editor_fg);
                underline_links(gfx, theme, layout, &b.links, lx, y + pad / 2.0, &mut link_rects);
            }
        }
        gfx.pop_clip();
        link_rects.retain(|(lr, _)| lr.bottom() > r.y && lr.y < r.bottom());
        link_rects
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blocks() {
        let md = "# Title\n\nSome *text* here\nand more.\n\n- one\n  - nested\n1. first\n\n```\nfn x() {}\n```\n> quote\n---\n";
        let blocks = parse(md);
        assert_eq!(blocks[0], (Kind::Heading(1), "Title".into()));
        assert_eq!(blocks[1], (Kind::Para, "Some *text* here and more.".into()));
        assert_eq!(blocks[2].0, Kind::Bullet("•".into(), 0));
        assert_eq!(blocks[3].0, Kind::Bullet("•".into(), 1));
        assert_eq!(blocks[4].0, Kind::Bullet("1.".into(), 0));
        assert_eq!(blocks[5], (Kind::Code, "fn x() {}".into()));
        assert_eq!(blocks[6], (Kind::Quote, "quote".into()));
        assert_eq!(blocks[7].0, Kind::Rule);
    }

    #[test]
    fn html_tables_and_continuations() {
        let md = "<p align=\"center\">\n  <b>Hi</b>\n</p>\n\n| a | b |\n| --- | --- |\n| c | d |\n\n- item\n  continues\n";
        let blocks = parse(md);
        let plain: Vec<String> = blocks.iter().map(|(_, t)| inline(t).0.trim().to_string()).collect();
        assert_eq!(plain[0], "Hi");
        assert_eq!(blocks[1].0, Kind::Table(vec![vec!["a".into(), "b".into()], vec!["c".into(), "d".into()]], true));
        assert_eq!(blocks[2], (Kind::Bullet("•".into(), 0), "item continues".into()));
    }

    #[test]
    fn images_and_html_headings() {
        assert_eq!(image_of("![shot](docs/a.png)"), Some(Kind::Image("docs/a.png".into(), "shot".into())));
        assert_eq!(image_of("![x](<a b.png> \"t\")"), Some(Kind::Image("a".into(), "x".into())));
        assert_eq!(image_of("  <img src=\"assets/i.png\" width=\"96\" alt=\"logo\">"), Some(Kind::Image("assets/i.png".into(), "logo".into())));
        assert_eq!(image_of("text with ![inline](x.png) image"), None);
        let blocks = parse("<h1 align=\"center\">Title</h1>\n");
        assert_eq!(blocks[0].0, Kind::Heading(1));
        assert_eq!(inline(&blocks[0].1).0, "Title");
    }

    #[test]
    fn inline_markup() {
        let (plain, spans) = inline("a **b** `c` [d](http://x) *e*");
        assert_eq!(plain, "a b c d e");
        assert!(spans.contains(&(2, 1, Style::Bold)));
        assert!(spans.contains(&(4, 1, Style::Code)));
        assert!(spans.contains(&(6, 1, Style::Link)));
        let (_, _, urls) = inline_full("see [a](docs/x.md) and **[b](https://e.com \"t\")**");
        assert_eq!(urls, vec!["docs/x.md".to_string(), "https://e.com".to_string()]);
        assert!(spans.contains(&(8, 1, Style::Italic)));
    }
}
