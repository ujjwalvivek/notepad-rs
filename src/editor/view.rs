//! Editor view: per-line text layouts, painting, hit testing, vertical
//! movement and scrolling. Only lines on screen are laid out; layouts are
//! cached per line and validated against the line's text, so editing and
//! scrolling cost scales with the viewport, never the file.

use std::collections::HashMap;
use std::ops::Range;

use windows::Win32::Graphics::DirectWrite::{IDWriteTextLayout, DWRITE_HIT_TEST_METRICS, DWRITE_LINE_METRICS, DWRITE_TEXT_METRICS};

use super::{char_class, CharClass, Editor};
use crate::gfx::{Align, Color, Font, Gfx, Icon, Rect};
use crate::text::buffer::Selection;
use crate::text::syntax::Token;

/// Stable id of a secret's text (reveal state survives line shifts).
fn secret_id(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}
use crate::ui::theme::Theme;

/// Lines longer than this are laid out in a window around the viewport
/// (no-wrap) so minified files stay fast.
const LONG_LINE: usize = 4_000;
const SEGMENT_PAD: usize = 400;
const SCROLLBAR_W: f32 = 12.0;
const SCROLL_MARGIN_LINES: f32 = 3.0;
/// Every masked secret occupies this many cells, whatever its length:
/// the length of a secret is part of the secret.
const MASK_CELLS: u32 = 8;

struct LineLayout {
    text: String,
    seg_start: usize,
    layout: IDWriteTextLayout,
    rows: usize,
    /// char index (within segment) -> UTF-16 index; None when 1:1.
    u16_map: Option<Vec<u32>>,
    seg_chars: usize,
    spans: Vec<(usize, usize, Token)>,
    /// Secret values in this segment (segment char ranges).
    secrets: Vec<Range<usize>>,
    /// The secrets currently masked: (segment char range, UTF-16 start of
    /// its fixed-width placeholder in the layout).
    masks: Vec<(Range<usize>, u32)>,
    /// Color swatches: (UTF-16 start of the 2-cell inlay, color).
    swatches: Vec<(u32, Color)>,
    key: (u64, u32, u8),
}

impl LineLayout {
    /// Line column (absolute) -> UTF-16 offset inside this layout.
    fn char_to_u16(&self, col: usize) -> u32 {
        let c = col.saturating_sub(self.seg_start).min(self.seg_chars);
        match &self.u16_map {
            Some(map) => map[c],
            None => c as u32,
        }
    }

    fn u16_to_char(&self, u: u32) -> usize {
        // Inside a placeholder: one past the secret's start, so a click on
        // a mask puts the caret inside the secret (which reveals it).
        for (r, ps) in &self.masks {
            if u > *ps && u < ps + MASK_CELLS {
                return self.seg_start + r.start + 1;
            }
        }
        let c = match &self.u16_map {
            Some(map) => match map.binary_search(&u) {
                Ok(i) => i,
                Err(i) => i.saturating_sub(1),
            },
            None => u as usize,
        };
        self.seg_start + c
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RowInfo {
    pub line: usize,
    pub y: f32,
    pub h: f32,
}

#[derive(Debug, Clone)]
pub enum DragMode {
    Text { origin: Range<usize>, granularity: u8 },
    Column { anchor_line: usize, anchor_x: f32 },
    Scrollbar { grab: f32 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Zone {
    Text,
    Bookmark(usize),
    LineNumber(usize),
    Fold(usize),
    /// A sticky-scroll header (jump to that line).
    Sticky(usize),
    ScrollThumb,
    ScrollTrack,
    Outside,
}

#[derive(Default)]
pub struct ViewState {
    pub rect: Rect,
    pub gutter_w: f32,
    pub text_x: f32,
    pub text_w: f32,
    pub rows: Vec<RowInfo>,
    cache: HashMap<usize, LineLayout>,
    hl: Option<(u64, usize, usize, HashMap<usize, Vec<(usize, usize, Token)>>)>,
    pub track: Rect,
    pub thumb: Rect,
    pub drag: Option<DragMode>,
    pub hover_gutter: bool,
    pub hover_thumb: bool,
    /// Extra paint area above / below the viewport (text flows under the
    /// floating header and footer chips).
    pub bleed: (f32, f32),
    /// Sticky-scroll header rows drawn last frame: (row rect, line).
    pub sticky: Vec<(Rect, usize)>,
}

impl ViewState {
    /// Drop all layouts (font, wrap width, theme or fold changes).
    pub fn invalidate(&mut self) {
        self.cache.clear();
        self.hl = None;
    }

    /// Text changed: layouts revalidate against line text; highlights redo.
    pub fn invalidate_text(&mut self) {
        self.hl = None;
    }
}

pub struct PaintOpts {
    pub focused: bool,
    pub caret_on: bool,
    pub show_whitespace: bool,
    pub mouse: Option<(f32, f32)>,
}

fn hit_test_range(layout: &IDWriteTextLayout, start: u32, len: u32) -> Vec<DWRITE_HIT_TEST_METRICS> {
    let mut buf = vec![DWRITE_HIT_TEST_METRICS::default(); 8];
    let mut count = 0u32;
    unsafe {
        if layout.HitTestTextRange(start, len, 0.0, 0.0, Some(&mut buf), &mut count).is_err() {
            buf = vec![DWRITE_HIT_TEST_METRICS::default(); count as usize];
            if layout.HitTestTextRange(start, len, 0.0, 0.0, Some(&mut buf), &mut count).is_err() {
                return Vec::new();
            }
        }
    }
    buf.truncate(count as usize);
    buf
}

impl Editor {
    fn wrap_width(&self) -> f32 {
        if self.wrap { (self.view.text_w - 8.0).max(40.0) } else { 0.0 }
    }

    /// Get (or build) the cached layout for `line`.
    fn line_layout(&mut self, gfx: &Gfx, theme: &Theme, line: usize) -> &LineLayout {
        let full_len = self.buffer.line_len(line);
        let wrap_w = self.wrap_width();
        let segmented = full_len > LONG_LINE && (!self.wrap || full_len > 50_000);
        let seg_start = if segmented {
            let col = (self.scroll.x / gfx.adv) as usize;
            (col.saturating_sub(SEGMENT_PAD) / 1000) * 1000
        } else {
            0
        };
        let key = (gfx.generation(), wrap_w.to_bits(), theme.name as u8);
        let text = if segmented {
            let r = self.buffer.line_range(line);
            let visible_cols = (self.view.text_w / gfx.adv) as usize + 2 * SEGMENT_PAD + 1000;
            let s = (r.start + seg_start).min(r.end);
            let e = (s + visible_cols).min(r.end);
            self.buffer.slice_string(s..e)
        } else {
            self.buffer.line_text(line)
        };
        // Secrets are detected once per text; which of them are masked
        // depends on the carets (inside = revealed) and the pinned set.
        let cached = self.view.cache.get(&line).filter(|c| c.text == text);
        let secrets = match cached {
            Some(c) => c.secrets.clone(),
            None => crate::text::secrets::find(&text),
        };
        let hidden: Vec<Range<usize>> = if self.mask_secrets && !secrets.is_empty() {
            let base = self.buffer.rope.line_to_char(line) + seg_start;
            let chars: Vec<char> = text.chars().collect();
            secrets
                .iter()
                .filter(|r| {
                    let (a, b) = (base + r.start, base + r.end);
                    let touched = self.sels.iter().any(|s| if s.is_empty() { a < s.head && s.head < b } else { s.start() < b && s.end() > a });
                    !touched && !self.revealed.contains(&secret_id(&chars[(*r).clone()].iter().collect::<String>()))
                })
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let valid = cached
            .map(|c| c.key == key && c.seg_start == seg_start && c.masks.iter().map(|m| &m.0).eq(hidden.iter()))
            .unwrap_or(false);
        if !valid {
            // Color literals get a swatch inlay (2 cells) just before them.
            let colors: Vec<(usize, Color)> = if crate::text::colors::wanted(self.lang.id) {
                crate::text::colors::find(&text).into_iter().filter(|(c, ..)| !hidden.iter().any(|h| h.contains(c))).map(|(c, rgb, a)| (c, crate::gfx::rgba(rgb, a))).collect()
            } else {
                Vec::new()
            };
            let mut swatches = Vec::new();
            // Display text: each masked secret becomes MASK_CELLS spaces;
            // the char -> UTF-16 map routes the secret's columns to it.
            let mut masks = Vec::new();
            let (display, mask_map) = if hidden.is_empty() && colors.is_empty() {
                (std::borrow::Cow::Borrowed(text.as_str()), None)
            } else {
                let chars: Vec<char> = text.chars().collect();
                let mut out = String::with_capacity(text.len());
                let mut map = Vec::with_capacity(chars.len() + 1);
                let (mut u, mut c, mut h, mut k) = (0u32, 0usize, 0usize, 0usize);
                while c < chars.len() {
                    if k < colors.len() && colors[k].0 == c {
                        swatches.push((u, colors[k].1));
                        out.push_str("  ");
                        u += 2;
                        k += 1;
                    }
                    if h < hidden.len() && c == hidden[h].start {
                        let r = hidden[h].clone();
                        map.push(u);
                        map.extend(std::iter::repeat_n(u + MASK_CELLS / 2, r.end - r.start - 1));
                        out.extend(std::iter::repeat_n(' ', MASK_CELLS as usize));
                        masks.push((r.clone(), u));
                        u += MASK_CELLS;
                        c = r.end;
                        h += 1;
                        continue;
                    }
                    map.push(u);
                    out.push(chars[c]);
                    u += chars[c].len_utf16() as u32;
                    c += 1;
                }
                map.push(u);
                (std::borrow::Cow::Owned(out), Some(map))
            };
            let utf16: Vec<u16> = display.encode_utf16().collect();
            let wrap = self.wrap && !segmented;
            let layout = gfx.layout(&utf16, Font::Mono, if wrap { wrap_w } else { 1_000_000.0 }, wrap);
            let mut count = 0u32;
            unsafe {
                let _ = layout.GetLineMetrics(None::<&mut [DWRITE_LINE_METRICS]>, &mut count);
            }
            let seg_chars = text.chars().count();
            let u16_map = if mask_map.is_some() {
                mask_map
            } else if utf16.len() != seg_chars {
                let mut map = Vec::with_capacity(seg_chars + 1);
                let mut u = 0u32;
                for c in text.chars() {
                    map.push(u);
                    u += c.len_utf16() as u32;
                }
                map.push(u);
                Some(map)
            } else {
                None
            };
            gfx.set_color(&layout, 0, utf16.len() as u32, theme.editor_fg);
            self.view.cache.insert(
                line,
                LineLayout { secrets, masks, swatches, text, seg_start, layout, rows: count.max(1) as usize, u16_map, spans: Vec::new(), key, seg_chars },
            );
        }
        self.view.cache.get(&line).unwrap()
    }

    fn line_height(&mut self, gfx: &Gfx, theme: &Theme, line: usize) -> f32 {
        if !self.wrap {
            return gfx.line_h;
        }
        self.line_layout(gfx, theme, line).rows as f32 * gfx.line_h
    }

    /// Compute gutter / text metrics for `rect` (call before paint & input).
    pub fn layout_view(&mut self, gfx: &Gfx, rect: Rect) {
        let digits = (self.buffer.len_lines().max(1) as f32).log10().floor() as usize + 1;
        let num_w = digits.max(3) as f32 * gfx.adv;
        // Bookmark lane 10 + numbers + 4 slack + 8 gap + fold lane 18.
        let gutter_w = (10.0 + num_w + 4.0 + 8.0 + 18.0).round();
        let text_w = (rect.w - gutter_w - SCROLLBAR_W).max(10.0);
        if self.view.text_w != text_w && self.wrap {
            self.view.cache.clear();
        }
        self.view.rect = rect;
        self.view.gutter_w = gutter_w;
        self.view.text_x = rect.x + gutter_w;
        self.view.text_w = text_w;
        self.view.track = Rect::new(rect.right() - SCROLLBAR_W, rect.y, SCROLLBAR_W, rect.h);
        if self.scroll.line >= self.buffer.len_lines() || self.is_hidden(self.scroll.line) {
            let l = self.scroll.line.min(self.buffer.len_lines() - 1);
            self.scroll.line = self.folds.iter().find(|(h, e)| l > *h && l <= *e).map(|(h, _)| *h).unwrap_or(l);
            self.scroll.offset = 0.0;
        }
    }

    // ------------------------------------------------------------ highlight

    fn ensure_highlights(&mut self, first: usize, last: usize) {
        let version = self.buffer.version();
        if let Some((v, f, l, _)) = &self.view.hl {
            if *v == version && *f <= first && *l >= last {
                return;
            }
        }
        let mut by_line: HashMap<usize, Vec<(usize, usize, Token)>> = HashMap::new();
        // Highlight a little beyond the viewport so small scrolls reuse it.
        let first = first.saturating_sub(20);
        let last = (last + 40).min(self.buffer.len_lines() - 1);
        let rope = self.buffer.rope.clone();
        if let (false, Some(spec)) = (self.lang.has_grammar(), self.lang.lite) {
            let mut in_block = crate::text::lite::block_open_before(&rope, first, spec);
            for line in first..=last {
                let (spans, open) = crate::text::lite::highlight_line_state(&self.buffer.line_text(line), spec, in_block);
                in_block = open;
                if !spans.is_empty() {
                    by_line.insert(line, spans);
                }
            }
        } else if let Some(syntax) = self.syntax() {
            let start_b = rope.line_to_byte(first);
            let end_b = if last + 1 < rope.len_lines() { rope.line_to_byte(last + 1) } else { rope.len_bytes() };
            for (range, token) in syntax.highlight(&rope, start_b..end_b) {
                let sc = rope.byte_to_char(range.start);
                let ec = rope.byte_to_char(range.end);
                let mut line = rope.char_to_line(sc);
                let mut pos = sc;
                while pos < ec && line < rope.len_lines() {
                    let line_start = rope.line_to_char(line);
                    let line_end = if line + 1 < rope.len_lines() { rope.line_to_char(line + 1) } else { rope.len_chars() };
                    let e = ec.min(line_end);
                    if e > pos {
                        by_line.entry(line).or_default().push((pos - line_start, e - line_start, token));
                    }
                    pos = line_end;
                    line += 1;
                }
            }
        }
        self.view.hl = Some((self.buffer.version(), first, last, by_line));
    }

    fn apply_spans(&mut self, gfx: &Gfx, theme: &Theme, line: usize) {
        let spans = self.view.hl.as_ref().and_then(|h| h.3.get(&line)).cloned().unwrap_or_default();
        let Some(entry) = self.view.cache.get_mut(&line) else { return };
        if entry.spans == spans {
            return;
        }
        let total = entry.char_to_u16(usize::MAX);
        gfx.set_color(&entry.layout, 0, total, theme.editor_fg);
        for (s, e, token) in &spans {
            if *e <= entry.seg_start {
                continue;
            }
            let a = entry.char_to_u16(*s);
            let b = entry.char_to_u16(*e);
            if b > a {
                gfx.set_color(&entry.layout, a, b - a, theme.token(*token));
            }
        }
        entry.spans = spans;
    }

    // ------------------------------------------------------------ geometry

    /// Top-left of `pos` relative to the text origin of its line, in DIPs.
    fn caret_xy(&mut self, gfx: &Gfx, theme: &Theme, pos: usize) -> (usize, f32, f32) {
        let line = self.buffer.rope.char_to_line(pos);
        let col = pos - self.buffer.rope.line_to_char(line);
        let entry = self.line_layout(gfx, theme, line);
        let u = entry.char_to_u16(col);
        let (mut x, mut y) = (0.0f32, 0.0f32);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = entry.layout.HitTestTextPosition(u, false, &mut x, &mut y, &mut m);
        }
        let seg_x = entry.seg_start as f32 * gfx.adv;
        (line, x + seg_x, y)
    }

    fn col_at_x(&mut self, gfx: &Gfx, theme: &Theme, line: usize, x: f32, row_y: f32) -> usize {
        let entry = self.line_layout(gfx, theme, line);
        let seg_x = entry.seg_start as f32 * gfx.adv;
        let mut trailing = windows::core::BOOL(0);
        let mut inside = windows::core::BOOL(0);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = entry.layout.HitTestPoint(x - seg_x, row_y, &mut trailing, &mut inside, &mut m);
        }
        let u = m.textPosition + if trailing.as_bool() { m.length } else { 0 };
        entry.u16_to_char(u).min(self.buffer.line_len(line))
    }

    /// Char position under window point (x, y).
    pub fn pos_at(&mut self, gfx: &Gfx, theme: &Theme, x: f32, y: f32) -> usize {
        let rows = self.view.rows.clone();
        let (line, row_y) = match rows.iter().find(|r| y >= r.y && y < r.y + r.h) {
            Some(r) => (r.line, y - r.y),
            None if rows.first().map(|r| y < r.y).unwrap_or(true) => {
                let first = rows.first().map(|r| r.line).unwrap_or(0);
                match self.prev_visible(first) {
                    Some(p) if y < self.view.rect.y => (p, 0.0),
                    _ => (first, 0.0),
                }
            }
            None => {
                let last = rows.last().unwrap();
                match self.next_visible(last.line) {
                    Some(n) if y > self.view.rect.bottom() => (n, 0.0),
                    _ => (last.line, last.h - 1.0),
                }
            }
        };
        let content_x = x - self.view.text_x + self.scroll.x;
        let col = self.col_at_x(gfx, theme, line, content_x, row_y);
        self.buffer.rope.line_to_char(line) + col
    }

    pub fn zone_at(&self, x: f32, y: f32) -> Zone {
        let v = &self.view;
        if !v.rect.contains(x, y) {
            return Zone::Outside;
        }
        if v.track.contains(x, y) {
            return if v.thumb.contains(x, y) { Zone::ScrollThumb } else { Zone::ScrollTrack };
        }
        if let Some((_, line)) = v.sticky.iter().find(|(r, _)| r.contains(x, y)) {
            return Zone::Sticky(*line);
        }
        if x < v.text_x {
            let line = v.rows.iter().find(|r| y >= r.y && y < r.y + r.h).map(|r| r.line);
            let Some(line) = line else { return Zone::Text };
            let gx = x - v.rect.x;
            return if gx < 10.0 {
                Zone::Bookmark(line)
            } else if gx >= v.gutter_w - 18.0 {
                Zone::Fold(line)
            } else {
                Zone::LineNumber(line)
            };
        }
        Zone::Text
    }

    // ------------------------------------------------------------ movement

    /// Move `pos` one visual row up/down, keeping `goal_x`.
    pub fn vertical(&mut self, gfx: &Gfx, theme: &Theme, pos: usize, goal: Option<f32>, down: bool) -> (usize, f32) {
        let (line, x, y) = self.caret_xy(gfx, theme, pos);
        let goal_x = goal.unwrap_or(x);
        let row = (y / gfx.line_h).round() as usize;
        let rows = self.line_layout(gfx, theme, line).rows;
        let (target_line, target_row) = if down {
            if row + 1 < rows {
                (line, row + 1)
            } else {
                match self.next_visible(line) {
                    Some(n) => (n, 0),
                    None => return (self.buffer.len_chars(), goal_x),
                }
            }
        } else if row > 0 {
            (line, row - 1)
        } else {
            match self.prev_visible(line) {
                Some(p) => {
                    let r = self.line_layout(gfx, theme, p).rows;
                    (p, r - 1)
                }
                None => return (0, goal_x),
            }
        };
        let row_y = target_row as f32 * gfx.line_h + gfx.line_h / 2.0;
        let col = self.col_at_x(gfx, theme, target_line, goal_x, row_y);
        (self.buffer.rope.line_to_char(target_line) + col, goal_x)
    }

    pub fn move_vertical(&mut self, gfx: &Gfx, theme: &Theme, down: bool, extend: bool, rows: usize) {
        let sels: Vec<Selection> = self.sels.clone();
        let mut out = Vec::with_capacity(sels.len());
        for s in sels {
            let start = if !extend && !s.is_empty() { if down { s.end() } else { s.start() } } else { s.head };
            let (mut pos, mut goal) = (start, s.goal_x);
            for _ in 0..rows.max(1) {
                let (p, g) = self.vertical(gfx, theme, pos, goal, down);
                pos = p;
                goal = Some(g);
            }
            let mut n = if extend { Selection::new(s.anchor, pos) } else { Selection::caret(pos) };
            n.goal_x = goal;
            out.push(n);
        }
        let p = self.primary;
        let goals: Vec<Option<f32>> = out.iter().map(|s| s.goal_x).collect();
        self.set_sels(out, p);
        if self.sels.len() == goals.len() {
            for (s, g) in self.sels.iter_mut().zip(goals) {
                s.goal_x = g;
            }
        }
    }

    /// Add a caret one row above/below the outermost selection.
    pub fn add_caret_vertical(&mut self, gfx: &Gfx, theme: &Theme, down: bool) {
        let edge = if down { *self.sels.last().unwrap() } else { self.sels[0] };
        let (pos, goal) = self.vertical(gfx, theme, edge.head, edge.goal_x, down);
        if pos == edge.head {
            return;
        }
        let mut sels = self.sels.clone();
        let mut n = Selection::caret(pos);
        n.goal_x = Some(goal);
        sels.push(n);
        let idx = sels.len() - 1;
        self.set_sels(sels, idx);
    }

    pub fn viewport_rows(&self, gfx: &Gfx) -> usize {
        ((self.view.rect.h / gfx.line_h).floor() as usize).max(1)
    }

    // ------------------------------------------------------------ scrolling

    pub fn scroll_by(&mut self, gfx: &Gfx, theme: &Theme, dy: f32) {
        self.scroll.offset += dy;
        while self.scroll.offset < 0.0 {
            match self.prev_visible(self.scroll.line) {
                Some(p) => {
                    self.scroll.line = p;
                    self.scroll.offset += self.line_height(gfx, theme, p);
                }
                None => {
                    self.scroll.offset = 0.0;
                    break;
                }
            }
        }
        loop {
            let h = self.line_height(gfx, theme, self.scroll.line);
            if self.scroll.offset < h {
                break;
            }
            match self.next_visible(self.scroll.line) {
                Some(n) => {
                    self.scroll.offset -= h;
                    self.scroll.line = n;
                }
                None => {
                    self.scroll.offset = 0.0;
                    break;
                }
            }
        }
    }

    pub fn scroll_x_by(&mut self, gfx: &Gfx, dx: f32) {
        if self.wrap {
            return;
        }
        let max = (self.max_line_chars as f32 * gfx.adv - self.view.text_w + 4.0 * gfx.adv).max(0.0);
        self.scroll.x = (self.scroll.x + dx).clamp(0.0, max);
    }

    /// Put display index `idx` at the top (scrollbar dragging).
    pub fn scroll_to_display(&mut self, idx: usize) {
        self.scroll.line = self.line_for_display_index(idx);
        self.scroll.offset = 0.0;
    }

    /// Scroll so `pos` is visible with a margin; `center` puts an
    /// off-screen target in the upper third (search, go to line).
    pub fn reveal(&mut self, gfx: &Gfx, theme: &Theme, pos: usize, center: bool) {
        let (line, x, y) = self.caret_xy(gfx, theme, pos);
        let view_h = self.view.rect.h;
        if view_h <= 0.0 {
            self.scroll.line = line;
            return;
        }
        let margin = (SCROLL_MARGIN_LINES * gfx.line_h).min(view_h / 3.0);
        // Distance from viewport top to the caret row.
        let caret_top = self.y_of_line(gfx, theme, line, view_h + margin * 2.0).map(|t| t + y);
        let need_up = caret_top.map(|t| t < margin && !(self.scroll.line == 0 && self.scroll.offset <= 0.0 && t >= 0.0)).unwrap_or(true);
        let need_down = caret_top.map(|t| t + gfx.line_h > view_h - margin).unwrap_or(false);
        if caret_top.is_none() && center || (center && (need_up || need_down)) {
            self.scroll.line = line;
            self.scroll.offset = y;
            self.scroll_by(gfx, theme, -(view_h / 3.0).floor());
        } else if need_up {
            self.scroll.line = line;
            self.scroll.offset = y;
            self.scroll_by(gfx, theme, -margin);
        } else if need_down {
            let t = caret_top.unwrap();
            self.scroll_by(gfx, theme, t + gfx.line_h - (view_h - margin));
        }
        // Horizontal.
        if !self.wrap {
            let m = 4.0 * gfx.adv;
            if x < self.scroll.x + m {
                self.scroll.x = (x - m).max(0.0);
            } else if x > self.scroll.x + self.view.text_w - m {
                self.scroll.x = x - self.view.text_w + m;
            }
            self.max_line_chars = self.max_line_chars.max((x / gfx.adv) as usize + 1);
        }
    }

    /// Y of `line`'s top relative to the viewport top, if it lies within
    /// `limit` pixels below the scroll position (None if above or too far).
    fn y_of_line(&mut self, gfx: &Gfx, theme: &Theme, line: usize, limit: f32) -> Option<f32> {
        if line < self.scroll.line {
            return None;
        }
        let mut y = -self.scroll.offset;
        let mut l = self.scroll.line;
        loop {
            if l == line {
                return Some(y);
            }
            y += self.line_height(gfx, theme, l);
            if y > limit {
                return None;
            }
            l = self.next_visible(l)?;
        }
    }

    // ------------------------------------------------------------ mouse

    pub fn mouse_down(&mut self, gfx: &Gfx, theme: &Theme, x: f32, y: f32, clicks: u32, shift: bool, ctrl: bool, alt: bool) {
        match self.zone_at(x, y) {
            Zone::ScrollThumb => {
                self.view.drag = Some(DragMode::Scrollbar { grab: y - self.view.thumb.y });
                return;
            }
            Zone::ScrollTrack => {
                let page = self.view.rect.h - gfx.line_h;
                let dy = if y < self.view.thumb.y { -page } else { page };
                self.scroll_by(gfx, theme, dy);
                return;
            }
            Zone::Bookmark(line) => {
                self.toggle_bookmark(line);
                return;
            }
            Zone::Sticky(line) => {
                // Scroll the definition to the top, caret on its first word.
                let start = self.buffer.rope.line_to_char(line);
                let indent = self.buffer.line_text(line).chars().take_while(|c| c.is_whitespace()).count();
                self.set_caret(start + indent);
                self.scroll.line = line;
                self.scroll.offset = 0.0;
                return;
            }
            Zone::Fold(line) if self.mask_secrets && self.fold_at_line(line).is_none() && !self.line_secret_ids(line).is_empty() => {
                let ids = self.line_secret_ids(line);
                if ids.iter().all(|id| self.revealed.contains(id)) {
                    for id in &ids {
                        self.revealed.remove(id);
                    }
                } else {
                    self.revealed.extend(ids);
                }
                return;
            }
            Zone::Fold(line) if self.is_foldable(line) || self.fold_at_line(line).is_some() => {
                self.toggle_fold(line);
                return;
            }
            Zone::LineNumber(line) | Zone::Fold(line) => {
                let start = self.buffer.rope.line_to_char(line);
                let end = if line + 1 < self.buffer.len_lines() { self.buffer.rope.line_to_char(line + 1) } else { self.buffer.len_chars() };
                let anchor = if shift { self.primary_sel().anchor } else { start };
                self.set_sels(vec![Selection::new(anchor, if shift && anchor > start { start } else { end })], 0);
                self.view.drag = Some(DragMode::Text { origin: start..end, granularity: 2 });
                return;
            }
            Zone::Outside => return,
            Zone::Text => {}
        }
        let pos = self.pos_at(gfx, theme, x, y);
        if alt && clicks == 1 {
            let line = self.buffer.rope.char_to_line(pos);
            let anchor_x = x - self.view.text_x + self.scroll.x;
            self.view.drag = Some(DragMode::Column { anchor_line: line, anchor_x });
            if !ctrl {
                self.set_caret(pos);
            }
            return;
        }
        let (origin, granularity) = match clicks {
            2 => (self.word_at(pos), 1),
            n if n >= 3 => {
                let line = self.buffer.rope.char_to_line(pos);
                let s = self.buffer.rope.line_to_char(line);
                let e = if line + 1 < self.buffer.len_lines() { self.buffer.rope.line_to_char(line + 1) } else { self.buffer.len_chars() };
                (s..e, 2)
            }
            _ => (pos..pos, 0),
        };
        if shift && clicks == 1 {
            let anchor = self.primary_sel().anchor;
            let p = self.primary;
            let mut sels = self.sels.clone();
            sels[p] = Selection::new(anchor, pos);
            self.set_sels(sels, p);
            self.view.drag = Some(DragMode::Text { origin: anchor..anchor, granularity: 0 });
            return;
        }
        let sel = Selection::new(origin.start, origin.end);
        if ctrl {
            let mut sels = self.sels.clone();
            // Ctrl+click on an existing caret removes it.
            if clicks == 1 && sels.len() > 1 {
                if let Some(i) = sels.iter().position(|s| s.is_empty() && s.head == pos) {
                    sels.remove(i);
                    self.set_sels(sels, 0);
                    return;
                }
            }
            sels.push(sel);
            let idx = sels.len() - 1;
            self.set_sels(sels, idx);
        } else {
            self.set_sels(vec![sel], 0);
        }
        self.view.drag = Some(DragMode::Text { origin, granularity });
    }

    pub fn mouse_drag(&mut self, gfx: &Gfx, theme: &Theme, x: f32, y: f32) {
        let Some(drag) = self.view.drag.clone() else { return };
        match drag {
            DragMode::Scrollbar { grab } => {
                let track = self.view.track;
                let thumb_h = self.view.thumb.h;
                let frac = ((y - grab - track.y) / (track.h - thumb_h).max(1.0)).clamp(0.0, 1.0);
                let max_top = self.visible_line_count().saturating_sub(1);
                self.scroll_to_display((frac * max_top as f32).round() as usize);
            }
            DragMode::Text { origin, granularity } => {
                let pos = self.pos_at(gfx, theme, x, y);
                let (anchor, head) = match granularity {
                    1 => {
                        let w = self.word_at(pos);
                        if pos < origin.start { (origin.end, w.start) } else { (origin.start, w.end.max(origin.end)) }
                    }
                    2 => {
                        let line = self.buffer.rope.char_to_line(pos);
                        let s = self.buffer.rope.line_to_char(line);
                        let e = if line + 1 < self.buffer.len_lines() { self.buffer.rope.line_to_char(line + 1) } else { self.buffer.len_chars() };
                        if pos < origin.start { (origin.end, s) } else { (origin.start, e.max(origin.end)) }
                    }
                    _ => (origin.start, pos),
                };
                let p = self.primary;
                let mut sels = self.sels.clone();
                if p < sels.len() {
                    sels[p] = Selection::new(anchor, head);
                }
                self.sels = sels;
                let p = self.primary;
                let mut sels = std::mem::take(&mut self.sels);
                self.primary = crate::text::buffer::normalize(&mut sels, p);
                self.sels = sels;
                self.autoscroll(gfx, theme, x, y);
            }
            DragMode::Column { anchor_line, anchor_x } => {
                let pos = self.pos_at(gfx, theme, x, y);
                let cur_line = self.buffer.rope.char_to_line(pos);
                let cur_x = x - self.view.text_x + self.scroll.x;
                let (a, b) = (anchor_line.min(cur_line), anchor_line.max(cur_line));
                let mut sels = Vec::new();
                let mut line = a;
                loop {
                    if !self.is_hidden(line) {
                        let ca = self.col_at_x(gfx, theme, line, anchor_x, gfx.line_h / 2.0);
                        let cb = self.col_at_x(gfx, theme, line, cur_x, gfx.line_h / 2.0);
                        let s = self.buffer.rope.line_to_char(line);
                        sels.push(Selection::new(s + ca, s + cb));
                    }
                    if line >= b || sels.len() > 100_000 {
                        break;
                    }
                    line += 1;
                }
                let primary = if cur_line >= anchor_line { sels.len() - 1 } else { 0 };
                self.sels = sels;
                self.primary = primary;
                self.autoscroll(gfx, theme, x, y);
            }
        }
    }

    fn autoscroll(&mut self, gfx: &Gfx, theme: &Theme, _x: f32, y: f32) {
        let r = self.view.rect;
        if y < r.y {
            self.scroll_by(gfx, theme, -(r.y - y).min(gfx.line_h * 3.0));
        } else if y > r.bottom() {
            self.scroll_by(gfx, theme, (y - r.bottom()).min(gfx.line_h * 3.0));
        }
    }

    pub fn mouse_up(&mut self) {
        self.view.drag = None;
        self.buffer.break_coalescing();
    }

    pub fn is_dragging(&self) -> bool {
        self.view.drag.is_some()
    }

    // ------------------------------------------------------------ paint

    pub fn paint(&mut self, gfx: &Gfx, theme: &Theme, opts: &PaintOpts) {
        let rect = self.view.rect;
        let line_h = gfx.line_h;
        let (bleed_top, bleed_bottom) = self.view.bleed;
        let full = Rect::new(rect.x, rect.y - bleed_top, rect.w, rect.h + bleed_top + bleed_bottom);
        gfx.fill(full, theme.editor_bg);

        // Lay out visible rows, including the bleed above / below.
        let mut rows = Vec::new();
        {
            let mut ya = rect.y - self.scroll.offset;
            let mut l = self.scroll.line;
            while ya > full.y {
                let Some(p) = self.prev_visible(l) else { break };
                let h = self.line_height(gfx, theme, p);
                ya -= h;
                rows.push(RowInfo { line: p, y: ya, h });
                l = p;
            }
            rows.reverse();
        }
        let mut y = rect.y - self.scroll.offset;
        let mut line = Some(self.scroll.line);
        while let Some(l) = line {
            if y >= full.bottom() {
                break;
            }
            let h = self.line_height(gfx, theme, l);
            rows.push(RowInfo { line: l, y, h });
            y += h;
            line = self.next_visible(l);
        }
        self.view.rows = rows.clone();
        if rows.is_empty() {
            return;
        }
        let first = rows[0].line;
        let last = rows[rows.len() - 1].line;
        self.ensure_highlights(first, last);
        for r in &rows {
            self.line_layout(gfx, theme, r.line);
            self.apply_spans(gfx, theme, r.line);
        }

        let rope = self.buffer.rope.clone();
        let text_x = self.view.text_x;
        let origin_x = text_x - self.scroll.x;
        let text_clip = Rect::new(text_x, full.y, self.view.text_w, full.h);
        let caret_lines: Vec<usize> = self.sels.iter().map(|s| rope.char_to_line(s.head)).collect();
        let empty_caret_lines: Vec<usize> =
            self.sels.iter().filter(|s| s.is_empty()).map(|s| rope.char_to_line(s.head)).collect();

        // Active line.
        for r in &rows {
            if empty_caret_lines.contains(&r.line) && self.sels.len() == 1 {
                gfx.fill(Rect::new(rect.x, r.y, rect.w - SCROLLBAR_W, r.h), theme.active_line);
            }
        }

        gfx.push_clip(text_clip);
        let vis_start = rope.line_to_char(first);
        let vis_end = if last + 1 < rope.len_lines() { rope.line_to_char(last + 1) } else { rope.len_chars() };

        // Background ranges: search matches, smart highlight, brackets.
        let mut bg: Vec<(Range<usize>, Color)> = Vec::new();
        let current = self.current_match();
        let ms = &self.search.matches;
        let lo = ms.partition_point(|m| m.end <= vis_start);
        for (i, m) in ms[lo..].iter().enumerate() {
            if m.start >= vis_end {
                break;
            }
            let color = if current == Some(lo + i) { theme.match_current_bg } else { theme.match_bg };
            bg.push((m.clone(), color));
        }
        bg.extend(self.smart_highlights(vis_start, vis_end).into_iter().map(|r| (r, theme.word_highlight)));
        if let Some((a, b)) = self.matching_brackets() {
            bg.push((a..a + 1, theme.bracket_bg));
            bg.push((b..b + 1, theme.bracket_bg));
        }
        for (range, color) in &bg {
            self.fill_range(gfx, theme, &rows, range.clone(), origin_x, *color, false);
        }
        // Selections.
        let sel_color = if opts.focused { theme.selection } else { theme.selection_inactive };
        let sels = self.sels.clone();
        for s in &sels {
            if !s.is_empty() && s.end() > vis_start && s.start() < vis_end {
                self.fill_range(gfx, theme, &rows, s.range(), origin_x, sel_color, true);
            }
        }

        // Indent guides.
        let tab_px = self.tab_size as f32 * gfx.adv;
        for r in &rows {
            let levels = self.guide_levels(r.line);
            for k in 1..levels {
                let gx = (origin_x + k as f32 * tab_px).round();
                if gx > text_x {
                    gfx.fill(Rect::new(gx, r.y, 1.0, r.h), theme.indent_guide);
                }
            }
        }

        // Text.
        for r in &rows {
            {
                let entry = self.view.cache.get(&r.line).unwrap();
                let seg_x = entry.seg_start as f32 * gfx.adv;
                gfx.draw_layout(&entry.layout, origin_x + seg_x, r.y, theme.editor_fg);
            }
            if opts.show_whitespace {
                self.paint_whitespace(gfx, theme, r, origin_x);
            }
            self.paint_secret_masks(gfx, theme, r, origin_x);
            self.paint_swatches(gfx, theme, r, origin_x);
            if self.fold_at_line(r.line).is_some() {
                let entry = self.view.cache.get(&r.line).unwrap();
                let seg_x = entry.seg_start as f32 * gfx.adv;
                let mut m = DWRITE_TEXT_METRICS::default();
                unsafe {
                    let _ = entry.layout.GetMetrics(&mut m);
                }
                let px = origin_x + seg_x + m.widthIncludingTrailingWhitespace + gfx.adv;
                let pill = Rect::new(px, r.y + r.h - line_h + 3.0, gfx.adv * 3.0, line_h - 6.0);
                gfx.fill_round(pill, 3.0, theme.hover);
                gfx.text("⋯", Font::Ui, pill, theme.text_muted, Align::Center);
            }
        }

        // Carets.
        if opts.focused && opts.caret_on {
            for s in &sels {
                let line = rope.char_to_line(s.head);
                if let Some(r) = rows.iter().find(|r| r.line == line) {
                    let (_, x, y) = self.caret_xy(gfx, theme, s.head);
                    gfx.fill(Rect::new((origin_x + x).round(), r.y + y, 2.0, line_h), theme.caret);
                }
            }
        }
        gfx.pop_clip();

        // Gutter.
        let gutter = Rect::new(rect.x, full.y, self.view.gutter_w, full.h);
        let hover_gutter = opts.mouse.map(|(x, y)| gutter.contains(x, y)).unwrap_or(false);
        self.view.hover_gutter = hover_gutter;
        let num_right = rect.x + self.view.gutter_w - 18.0 - 8.0;
        for r in &rows {
            let active = caret_lines.contains(&r.line);
            let color = if active { theme.line_number_active } else { theme.line_number };
            let num_rect = Rect::new(rect.x + 10.0, r.y, num_right - rect.x - 10.0, line_h);
            gfx.text(&(r.line + 1).to_string(), Font::Mono, num_rect, color, Align::Right);
            // Git change bar, flush against the text edge.
            let mi = self.git_marks.partition_point(|m| m.0 < r.line);
            for (_, mark) in self.git_marks[mi..].iter().take_while(|m| m.0 == r.line) {
                let bx = rect.x + self.view.gutter_w - 3.0;
                match mark {
                    crate::text::diff::Mark::Added => gfx.fill(Rect::new(bx, r.y, 2.5, r.h), theme.git_added),
                    crate::text::diff::Mark::Modified => gfx.fill(Rect::new(bx, r.y, 2.5, r.h), theme.git_modified),
                    // A small wedge on the boundary where lines went.
                    crate::text::diff::Mark::Deleted => gfx.fill(Rect::new(bx - 3.0, r.y - 1.5, 5.5, 3.0), theme.git_deleted),
                }
            }
            if self.bookmarks.binary_search(&r.line).is_ok() {
                gfx.fill(Rect::new(rect.x + 3.0, r.y + 3.0, 3.0, line_h - 6.0), theme.accent);
            }
            let fold_rect = Rect::new(rect.x + self.view.gutter_w - 20.0, r.y, 16.0, line_h);
            let secrets = if self.mask_secrets { self.line_secret_ids(r.line) } else { Vec::new() };
            if self.fold_at_line(r.line).is_some() {
                gfx.icon(Icon::ChevronRight, fold_rect.inset(3.0, (fold_rect.h - 10.0) / 2.0), theme.text, 1.0);
            } else if !secrets.is_empty() {
                // Eye: the line holds secrets. Accent = pinned visible.
                let shown = secrets.iter().all(|id| self.revealed.contains(id));
                let color = if shown { theme.accent } else if hover_gutter { theme.text_muted } else { theme.line_number };
                gfx.icon(Icon::Eye, Rect::new(fold_rect.x + 1.0, r.y + (line_h - 13.0) / 2.0, 13.0, 13.0), color, 1.0);
            } else if hover_gutter && self.is_foldable(r.line) {
                gfx.icon(Icon::ChevronDown, fold_rect.inset(3.0, (fold_rect.h - 10.0) / 2.0), theme.fold_marker, 1.0);
            }
        }

        self.paint_sticky(gfx, theme, rect, full, origin_x);
        self.paint_scrollbar(gfx, theme, opts);
    }

    /// Sticky scroll: the definitions enclosing the top line stay pinned
    /// under the header (outermost first, at most 4), each a real line
    /// with its number; click one to jump there.
    fn paint_sticky(&mut self, gfx: &Gfx, theme: &Theme, rect: Rect, full: Rect, origin_x: f32) {
        self.view.sticky.clear();
        if !self.sticky_scroll || (self.scroll.line == 0 && self.scroll.offset == 0.0) {
            return;
        }
        let line_h = gfx.line_h;
        let top = self.scroll.line;
        let mut scopes = self.scopes_at(top);
        if scopes.len() > 4 {
            scopes.drain(..scopes.len() - 4);
        }
        // A scope whose end is already under the pinned rows lets go.
        while let Some(last) = scopes.last() {
            if last.end_line < top + scopes.len() {
                scopes.pop();
            } else {
                break;
            }
        }
        if scopes.is_empty() {
            return;
        }
        // Colors for lines far above the highlighted window.
        let rope = self.buffer.rope.clone();
        let version = self.buffer.version();
        for s in &scopes {
            let known = self.view.hl.as_ref().map(|h| h.0 == version && h.3.contains_key(&s.line)).unwrap_or(false);
            if !known && self.lang.has_grammar() {
                let a = rope.line_to_byte(s.line);
                let b = if s.line + 1 < rope.len_lines() { rope.line_to_byte(s.line + 1) } else { rope.len_bytes() };
                let spans: Vec<(usize, usize, Token)> = self
                    .syntax()
                    .map(|syn| syn.highlight(&rope, a..b))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(r, t)| (rope.byte_to_char(r.start) - rope.line_to_char(s.line), rope.byte_to_char(r.end) - rope.line_to_char(s.line), t))
                    .collect();
                if let Some(h) = self.view.hl.as_mut().filter(|h| h.0 == version) {
                    h.3.insert(s.line, spans);
                }
            }
        }
        let h = scopes.len() as f32 * line_h;
        let w = rect.w - SCROLLBAR_W;
        // One recessed shelf in the rail's tone from the window top down
        // Opaque above (no text under the header), then the pinned lines in
        // a hand-drawn box that spans the code only; numbers stay in the gutter.
        gfx.fill(Rect::new(rect.x, full.y, rect.w, rect.y - full.y), theme.editor_bg);
        gfx.fill(Rect::new(rect.x, rect.y, w, h + 6.0), theme.editor_bg);
        let bx = self.view.text_x - 8.0;
        let boxr = Rect::new(bx, rect.y + 1.0, rect.x + w - bx - 6.0, h + 2.0);
        gfx.fill(boxr, theme.rail_bg);
        gfx.sketch_rect(boxr, theme.border_strong, 1.0, 211);
        let num_right = rect.x + self.view.gutter_w - 18.0 - 8.0;
        for (k, s) in scopes.iter().enumerate() {
            let y = rect.y + 2.0 + k as f32 * line_h;
            let row = Rect::new(rect.x, y, rect.w - SCROLLBAR_W, line_h);
            gfx.text(&(s.line + 1).to_string(), Font::Mono, Rect::new(rect.x + 10.0, y, num_right - rect.x - 10.0, line_h), theme.line_number, Align::Right);
            self.line_layout(gfx, theme, s.line);
            self.apply_spans(gfx, theme, s.line);
            let entry = self.view.cache.get(&s.line).unwrap();
            let seg_x = entry.seg_start as f32 * gfx.adv;
            gfx.push_clip(Rect::new(self.view.text_x, y, boxr.right() - self.view.text_x - 4.0, line_h));
            gfx.draw_layout(&entry.layout, origin_x + seg_x, y, theme.editor_fg);
            gfx.pop_clip();
            self.paint_secret_masks(gfx, theme, &RowInfo { line: s.line, y, h: line_h }, origin_x);
            self.paint_swatches(gfx, theme, &RowInfo { line: s.line, y, h: line_h }, origin_x);
            self.view.sticky.push((row, s.line));
        }
    }

    /// Ids of the secrets on a laid-out line (empty when not on screen).
    fn line_secret_ids(&self, line: usize) -> Vec<u64> {
        let Some(entry) = self.view.cache.get(&line) else { return Vec::new() };
        if entry.secrets.is_empty() {
            return Vec::new();
        }
        let chars: Vec<char> = entry.text.chars().collect();
        entry.secrets.iter().map(|r| secret_id(&chars[r.clone()].iter().collect::<String>())).collect()
    }

    /// A small filled square (hand-drawn edge) before each color literal.
    fn paint_swatches(&mut self, gfx: &Gfx, theme: &Theme, r: &RowInfo, origin_x: f32) {
        let Some(entry) = self.view.cache.get(&r.line) else { return };
        let seg_x = entry.seg_start as f32 * gfx.adv;
        let side = (gfx.line_h * 0.5).round().clamp(7.0, 11.0);
        for (u, color) in &entry.swatches {
            for m in hit_test_range(&entry.layout, *u, 1) {
                let x = (origin_x + seg_x + m.left + (m.width - side) / 2.0).round();
                let y = (r.y + m.top + (gfx.line_h - side) / 2.0).round();
                let sq = Rect::new(x, y, side, side);
                gfx.fill(sq, *color);
                gfx.outline(sq, theme.text_dim.alpha(0.6));
            }
        }
    }

    /// Draw each masked secret's placeholder as a chip of square dots
    /// (always MASK_CELLS wide: the length is hidden too).
    fn paint_secret_masks(&mut self, gfx: &Gfx, theme: &Theme, r: &RowInfo, origin_x: f32) {
        let Some(entry) = self.view.cache.get(&r.line) else { return };
        let seg_x = entry.seg_start as f32 * gfx.adv;
        let d = (gfx.adv * 0.55).round().clamp(4.0, 7.0);
        for (_, ps) in &entry.masks {
            for m in hit_test_range(&entry.layout, *ps, MASK_CELLS) {
                let cell = Rect::new(origin_x + seg_x + m.left, r.y + m.top, m.width, gfx.line_h);
                let chip = Rect::new(cell.x + 1.0, cell.y + 3.0, cell.w - 2.0, cell.h - 6.0);
                gfx.fill_round(chip, 3.0, theme.accent.alpha(0.12));
                let cells = (m.width / gfx.adv).round().max(1.0) as usize;
                let cy = (chip.y + (chip.h - d) / 2.0).round();
                for k in 0..cells {
                    let cx = (cell.x + (k as f32 + 0.5) * gfx.adv - d / 2.0).round();
                    gfx.fill(Rect::new(cx, cy, d, d), theme.accent.alpha(0.70));
                }
            }
        }
    }

    /// Fill the visual extent of a char range across visible rows.
    fn fill_range(&mut self, gfx: &Gfx, theme: &Theme, rows: &[RowInfo], range: Range<usize>, origin_x: f32, color: Color, newline_tail: bool) {
        let rope = self.buffer.rope.clone();
        for r in rows {
            let ls = rope.line_to_char(r.line);
            let le = ls + self.buffer.line_len(r.line);
            if range.end < ls || range.start > le || (range.end == ls && !range.is_empty() && range.start < ls) {
                continue;
            }
            let a = range.start.max(ls) - ls;
            let b = range.end.min(le) - ls;
            let entry = self.line_layout(gfx, theme, r.line);
            let seg_x = entry.seg_start as f32 * gfx.adv;
            let ua = entry.char_to_u16(a);
            let ub = entry.char_to_u16(b);
            if ub > ua {
                for m in hit_test_range(&entry.layout, ua, ub - ua) {
                    gfx.fill(Rect::new(origin_x + seg_x + m.left, r.y + m.top, m.width, gfx.line_h), color);
                }
            }
            // Selected newline: a small block after the line end.
            if newline_tail && range.end > le && range.start <= le {
                let mut x = 0.0f32;
                let mut y = 0.0f32;
                let mut m = DWRITE_HIT_TEST_METRICS::default();
                unsafe {
                    let _ = entry.layout.HitTestTextPosition(entry.char_to_u16(b), false, &mut x, &mut y, &mut m);
                }
                gfx.fill(Rect::new(origin_x + seg_x + x, r.y + y, gfx.adv * 0.6, gfx.line_h), color);
            }
        }
    }

    fn guide_levels(&self, line: usize) -> usize {
        let width = |l: usize| -> Option<usize> {
            let mut w = 0usize;
            for c in self.buffer.rope.line(l).chars() {
                match c {
                    ' ' => w += 1,
                    '\t' => w += self.tab_size - w % self.tab_size,
                    '\n' | '\r' => return None,
                    _ => return Some(w),
                }
            }
            None
        };
        let w = match width(line) {
            Some(w) => w,
            None => {
                // Blank line: continue guides from the surrounding block.
                let total = self.buffer.len_lines();
                let prev = (line.saturating_sub(40)..line).rev().find_map(width).unwrap_or(0);
                let next = (line + 1..(line + 40).min(total)).find_map(width).unwrap_or(0);
                prev.min(next) + self.tab_size
            }
        };
        (w + self.tab_size - 1) / self.tab_size
    }

    fn paint_whitespace(&mut self, gfx: &Gfx, theme: &Theme, r: &RowInfo, origin_x: f32) {
        let entry = self.view.cache.get(&r.line).unwrap();
        let seg_x = entry.seg_start as f32 * gfx.adv;
        for (i, c) in entry.text.chars().enumerate() {
            if c != ' ' && c != '\t' || entry.masks.iter().any(|(m, _)| m.contains(&i)) {
                continue;
            }
            let u = entry.char_to_u16(entry.seg_start + i);
            let (mut x, mut y) = (0.0f32, 0.0f32);
            let mut m = DWRITE_HIT_TEST_METRICS::default();
            unsafe {
                let _ = entry.layout.HitTestTextPosition(u, false, &mut x, &mut y, &mut m);
            }
            let cx = origin_x + seg_x + x;
            let cy = r.y + y + gfx.line_h / 2.0;
            if c == ' ' {
                gfx.fill(Rect::new((cx + m.width / 2.0 - 1.0).round(), (cy - 1.0).round(), 2.0, 2.0), theme.whitespace);
            } else {
                gfx.fill(Rect::new(cx + 2.0, cy.round(), (m.width - 4.0).max(2.0), 1.0), theme.whitespace);
            }
        }
    }

    /// Notepad++ "smart highlight": other occurrences of a selected word.
    fn smart_highlights(&self, vis_start: usize, vis_end: usize) -> Vec<Range<usize>> {
        let p = self.primary_sel();
        if p.is_empty() || self.sels.len() > 1 || p.end() - p.start() > 200 {
            return Vec::new();
        }
        let word = self.word_at(p.start());
        if word != p.range() || char_class(self.buffer.char_at(p.start()).unwrap_or(' ')) != CharClass::Word {
            return Vec::new();
        }
        let needle = self.buffer.slice_string(p.range());
        let hay = self.buffer.slice_string(vis_start..vis_end);
        let n = needle.chars().count();
        let mut out = Vec::new();
        let (mut lb, mut lc) = (0usize, 0usize);
        for (b, _) in hay.match_indices(&needle) {
            let c = lc + hay[lb..b].chars().count();
            lb = b;
            lc = c;
            let start = vis_start + c;
            let before_ok = start == 0 || char_class(self.buffer.char_at(start - 1).unwrap_or(' ')) != CharClass::Word;
            let after_ok = char_class(self.buffer.char_at(start + n).unwrap_or(' ')) != CharClass::Word;
            if before_ok && after_ok && start != p.start() {
                out.push(start..start + n);
            }
        }
        out
    }

    fn matching_brackets(&self) -> Option<(usize, usize)> {
        let p = self.primary_sel();
        if !p.is_empty() || self.sels.len() > 1 {
            return None;
        }
        let rope = &self.buffer.rope;
        let pairs = [('(', ')'), ('[', ']'), ('{', '}')];
        let candidates = [Some(p.head), p.head.checked_sub(1)];
        for pos in candidates.into_iter().flatten() {
            let Some(c) = self.buffer.char_at(pos) else { continue };
            for (open, close) in pairs {
                if c == open {
                    let mut depth = 0i32;
                    for (i, ch) in rope.chars_at(pos).enumerate().take(50_000) {
                        if ch == open {
                            depth += 1;
                        } else if ch == close {
                            depth -= 1;
                            if depth == 0 {
                                return Some((pos, pos + i));
                            }
                        }
                    }
                } else if c == close {
                    let mut depth = 0i32;
                    let mut it = rope.chars_at(pos + 1).reversed();
                    let mut i = pos + 1;
                    while let Some(ch) = it.next() {
                        i -= 1;
                        if pos + 1 - i > 50_000 {
                            break;
                        }
                        if ch == close {
                            depth += 1;
                        } else if ch == open {
                            depth -= 1;
                            if depth == 0 {
                                return Some((i, pos));
                            }
                        }
                    }
                }
            }
        }
        None
    }

    fn paint_scrollbar(&mut self, gfx: &Gfx, theme: &Theme, opts: &PaintOpts) {
        let track = self.view.track;
        let total = self.visible_line_count().max(1);
        let view_rows = self.viewport_rows(gfx);
        // Markers: matches, carets, bookmarks.
        let mark = |line: usize, total: usize| track.y + (line as f32 / total as f32) * track.h;
        let mut used = vec![false; track.h.max(1.0) as usize + 2];
        let rope = &self.buffer.rope;
        for m in &self.search.matches {
            let y = mark(self.display_index(rope.char_to_line(m.start)), total);
            let slot = (y - track.y) as usize;
            if slot < used.len() && !used[slot] {
                used[slot] = true;
                gfx.fill(Rect::new(track.x + 2.0, y, track.w - 4.0, 2.0), theme.match_current_bg);
            }
        }
        for b in &self.bookmarks {
            gfx.fill(Rect::new(track.x + 2.0, mark(self.display_index(*b), total), track.w - 4.0, 2.0), theme.accent);
        }
        for s in &self.sels {
            let y = mark(self.display_index(rope.char_to_line(s.head)), total);
            gfx.fill(Rect::new(track.x + 2.0, y, track.w - 4.0, 2.0), theme.text_muted);
        }
        if total <= view_rows && self.scroll.line == 0 && self.scroll.offset == 0.0 {
            self.view.thumb = Rect::default();
            return;
        }
        let thumb_h = (track.h * view_rows as f32 / (total + view_rows) as f32).max(24.0).min(track.h);
        let top = self.display_index(self.scroll.line) as f32;
        let frac = (top / (total.saturating_sub(1)).max(1) as f32).clamp(0.0, 1.0);
        let thumb = Rect::new(track.x + 3.0, track.y + frac * (track.h - thumb_h), track.w - 6.0, thumb_h);
        self.view.thumb = Rect::new(track.x, thumb.y, track.w, thumb.h);
        let hover = opts.mouse.map(|(x, y)| self.view.thumb.contains(x, y)).unwrap_or(false)
            || matches!(self.view.drag, Some(DragMode::Scrollbar { .. }));
        self.view.hover_thumb = hover;
        gfx.fill(thumb, if hover { theme.scrollbar_thumb_hover } else { theme.scrollbar_thumb });
        // Horizontal indicator (no-wrap, content wider than view).
        if !self.wrap {
            let content_w = self.max_line_chars as f32 * gfx.adv + 4.0 * gfx.adv;
            if content_w > self.view.text_w {
                let r = self.view.rect;
                let w = self.view.text_w * self.view.text_w / content_w;
                let x = self.view.text_x + (self.scroll.x / (content_w - self.view.text_w).max(1.0)) * (self.view.text_w - w);
                gfx.fill(Rect::new(x, r.bottom() - 5.0, w.max(24.0), 4.0), theme.scrollbar_thumb);
            }
        }
    }

    /// Screen rect of the primary caret (IME composition window).
    pub fn caret_rect(&mut self, gfx: &Gfx, theme: &Theme) -> Option<Rect> {
        let head = self.primary_sel().head;
        let line = self.buffer.rope.char_to_line(head);
        let row = self.view.rows.iter().find(|r| r.line == line).copied()?;
        let (_, x, y) = self.caret_xy(gfx, theme, head);
        Some(Rect::new(self.view.text_x - self.scroll.x + x, row.y + y, 2.0, gfx.line_h))
    }
}
