//! Multi-line, wrapping text field (the agent composer). Grows with its
//! text up to a cap, then scrolls. Enter is left to the caller (send vs
//! newline); Up / Down at the first / last line are too (history).

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::DirectWrite::{IDWriteTextLayout, DWRITE_HIT_TEST_METRICS, DWRITE_TEXT_METRICS};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::editor::{char_class, CharClass};
use crate::gfx::{utf16, Align, Font, Gfx, Rect};
use crate::platform::{clipboard, window::Mods};
use crate::ui::input::InputKey;
use crate::ui::theme::Theme;

#[derive(Default)]
pub struct TextArea {
    chars: Vec<char>,
    cursor: usize,
    anchor: usize,
    scroll: f32,
    /// Last layout and its origin (for clicks and vertical movement).
    layout: Option<(IDWriteTextLayout, f32, f32)>,
    goal_x: Option<f32>,
    undo: Vec<(Vec<char>, usize)>,
    pub placeholder: &'static str,
}

impl TextArea {
    pub fn new(placeholder: &'static str) -> Self {
        Self { placeholder, ..Default::default() }
    }

    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn set(&mut self, text: &str) {
        self.chars = text.chars().filter(|c| *c != '\r').collect();
        self.cursor = self.chars.len();
        self.anchor = self.cursor;
        self.goal_x = None;
    }

    fn snapshot(&mut self) {
        if self.undo.len() >= 200 {
            self.undo.remove(0);
        }
        self.undo.push((self.chars.clone(), self.cursor));
    }

    fn sel(&self) -> (usize, usize) {
        (self.anchor.min(self.cursor), self.anchor.max(self.cursor))
    }

    fn delete_sel(&mut self) -> bool {
        let (a, b) = self.sel();
        if a == b {
            return false;
        }
        self.chars.drain(a..b);
        self.cursor = a;
        self.anchor = a;
        true
    }

    /// Insert text at the caret (newlines kept).
    pub fn insert(&mut self, s: &str) {
        self.snapshot();
        self.delete_sel();
        let new: Vec<char> = s.chars().filter(|c| *c != '\r').collect();
        let n = new.len();
        self.chars.splice(self.cursor..self.cursor, new);
        self.cursor += n;
        self.anchor = self.cursor;
        self.goal_x = None;
    }

    pub fn char(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        let mut buf = [0u8; 4];
        self.insert(c.encode_utf8(&mut buf));
    }

    /// The word just before the caret (back to whitespace): its start and
    /// text, e.g. `@src/ma` while typing a mention.
    pub fn token_before_cursor(&self) -> (usize, String) {
        let mut s = self.cursor;
        while s > 0 && !self.chars[s - 1].is_whitespace() {
            s -= 1;
        }
        (s, self.chars[s..self.cursor].iter().collect())
    }

    /// Replace `start..caret` with `text` (completing a mention).
    pub fn replace_before_cursor(&mut self, start: usize, text: &str) {
        self.snapshot();
        let new: Vec<char> = text.chars().collect();
        let n = new.len();
        self.chars.splice(start..self.cursor, new);
        self.cursor = start + n;
        self.anchor = self.cursor;
    }

    /// Remove the first occurrence of `needle` (and one following space).
    pub fn remove_text(&mut self, needle: &str) {
        let text = self.text();
        if let Some(i) = text.find(needle) {
            let a = text[..i].chars().count();
            let mut b = a + needle.chars().count();
            if self.chars.get(b) == Some(&' ') {
                b += 1;
            }
            self.snapshot();
            self.chars.drain(a..b);
            self.cursor = self.cursor.min(self.chars.len());
            self.anchor = self.cursor;
        }
    }

    fn word_left(&self, mut p: usize) -> usize {
        while p > 0 && char_class(self.chars[p - 1]) == CharClass::Space {
            p -= 1;
        }
        if p > 0 {
            let c = char_class(self.chars[p - 1]);
            while p > 0 && char_class(self.chars[p - 1]) == c {
                p -= 1;
            }
        }
        p
    }

    fn word_right(&self, mut p: usize) -> usize {
        let n = self.chars.len();
        while p < n && char_class(self.chars[p]) == CharClass::Space {
            p += 1;
        }
        if p < n {
            let c = char_class(self.chars[p]);
            while p < n && char_class(self.chars[p]) == c {
                p += 1;
            }
        }
        p
    }

    fn move_to(&mut self, p: usize, extend: bool) {
        self.cursor = p.min(self.chars.len());
        if !extend {
            self.anchor = self.cursor;
        }
    }

    fn u16_of(&self, idx: usize) -> u32 {
        self.chars[..idx.min(self.chars.len())].iter().map(|c| c.len_utf16() as u32).sum()
    }

    fn char_of(&self, u: u32) -> usize {
        let mut acc = 0u32;
        for (i, c) in self.chars.iter().enumerate() {
            if acc >= u {
                return i;
            }
            acc += c.len_utf16() as u32;
        }
        self.chars.len()
    }

    fn caret_point(&self, idx: usize) -> Option<(f32, f32, f32)> {
        let (layout, _, _) = self.layout.as_ref()?;
        let (mut x, mut y) = (0.0f32, 0.0f32);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            layout.HitTestTextPosition(self.u16_of(idx), false, &mut x, &mut y, &mut m).ok()?;
        }
        Some((x, y, m.height.max(1.0)))
    }

    fn index_at(&self, x: f32, y: f32) -> Option<usize> {
        let (layout, _, _) = self.layout.as_ref()?;
        let mut trailing = windows::core::BOOL(0);
        let mut inside = windows::core::BOOL(0);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            layout.HitTestPoint(x, y, &mut trailing, &mut inside, &mut m).ok()?;
        }
        Some(self.char_of(m.textPosition + if trailing.as_bool() { m.length } else { 0 }))
    }

    /// Up / Down by visual line; None at the first / last line.
    fn vertical(&mut self, down: bool) -> Option<usize> {
        let (x, y, h) = self.caret_point(self.cursor)?;
        let goal = *self.goal_x.get_or_insert(x);
        let total = self.layout.as_ref().map(|(l, _, _)| {
            let mut m = DWRITE_TEXT_METRICS::default();
            unsafe {
                let _ = l.GetMetrics(&mut m);
            }
            m.height
        })?;
        let ty = if down { y + h * 1.5 } else { y - h * 0.5 };
        if ty < 0.0 || ty > total {
            return None;
        }
        self.index_at(goal, ty)
    }

    fn line_start(&self, p: usize) -> usize {
        self.chars[..p].iter().rposition(|c| *c == '\n').map(|i| i + 1).unwrap_or(0)
    }

    fn line_end(&self, p: usize) -> usize {
        self.chars[p..].iter().position(|c| *c == '\n').map(|i| p + i).unwrap_or(self.chars.len())
    }

    pub fn key(&mut self, hwnd: HWND, vk: u16, mods: Mods) -> InputKey {
        let k = VIRTUAL_KEY(vk);
        let (ctrl, shift) = (mods.ctrl && !mods.alt, mods.shift);
        if !matches!(k, VK_UP | VK_DOWN) {
            self.goal_x = None;
        }
        match k {
            VK_LEFT => {
                let (a, _) = self.sel();
                let p = if ctrl { self.word_left(self.cursor) } else if !shift && self.anchor != self.cursor { a } else { self.cursor.saturating_sub(1) };
                self.move_to(p, shift);
            }
            VK_RIGHT => {
                let (_, b) = self.sel();
                let p = if ctrl { self.word_right(self.cursor) } else if !shift && self.anchor != self.cursor { b } else { self.cursor + 1 };
                self.move_to(p, shift);
            }
            VK_UP | VK_DOWN => match self.vertical(k == VK_DOWN) {
                Some(p) => self.move_to(p, shift),
                None => return InputKey::Ignored,
            },
            VK_HOME => {
                let p = if ctrl { 0 } else { self.line_start(self.cursor) };
                self.move_to(p, shift);
            }
            VK_END => {
                let p = if ctrl { self.chars.len() } else { self.line_end(self.cursor) };
                self.move_to(p, shift);
            }
            VK_BACK => {
                self.snapshot();
                if !self.delete_sel() {
                    if self.cursor == 0 {
                        self.undo.pop();
                        return InputKey::Handled;
                    }
                    let from = if ctrl { self.word_left(self.cursor) } else { self.cursor - 1 };
                    self.chars.drain(from..self.cursor);
                    self.cursor = from;
                    self.anchor = from;
                }
                return InputKey::Changed;
            }
            VK_DELETE => {
                self.snapshot();
                if !self.delete_sel() {
                    if self.cursor >= self.chars.len() {
                        self.undo.pop();
                        return InputKey::Handled;
                    }
                    let to = if ctrl { self.word_right(self.cursor) } else { self.cursor + 1 };
                    self.chars.drain(self.cursor..to);
                }
                return InputKey::Changed;
            }
            _ if ctrl && k == VK_A => {
                self.anchor = 0;
                self.cursor = self.chars.len();
            }
            _ if ctrl && k == VK_Z => {
                if let Some((chars, cur)) = self.undo.pop() {
                    self.chars = chars;
                    self.cursor = cur.min(self.chars.len());
                    self.anchor = self.cursor;
                    return InputKey::Changed;
                }
            }
            _ if ctrl && (k == VK_C || k == VK_X) => {
                let (a, b) = self.sel();
                if a < b {
                    clipboard::set(hwnd, &self.chars[a..b].iter().collect::<String>());
                    if k == VK_X {
                        self.snapshot();
                        self.delete_sel();
                        return InputKey::Changed;
                    }
                }
            }
            _ if ctrl && k == VK_V => {
                if let Some(t) = clipboard::get(hwnd) {
                    self.insert(&t);
                    return InputKey::Changed;
                }
            }
            _ => return InputKey::Ignored,
        }
        InputKey::Handled
    }

    pub fn click(&mut self, x: f32, y: f32, shift: bool, clicks: u32) {
        let Some((_, ox, oy)) = &self.layout else { return };
        let (ox, oy) = (*ox, *oy);
        if let Some(p) = self.index_at(x - ox, y - oy) {
            if clicks >= 2 {
                self.anchor = self.word_left(p);
                self.cursor = self.word_right(p);
            } else {
                self.move_to(p, shift);
            }
        }
        self.goal_x = None;
    }

    /// Height the text needs at `width` (at least one line).
    pub fn content_height(&self, gfx: &Gfx, width: f32) -> f32 {
        let text: String = if self.chars.is_empty() { " ".into() } else { self.chars.iter().collect() };
        let layout = gfx.layout(&utf16(&text), Font::Ui, width.max(20.0), true);
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = layout.GetMetrics(&mut m);
        }
        m.height.max(gfx.ui_line_h())
    }

    pub fn paint(&mut self, gfx: &Gfx, theme: &Theme, r: Rect, focused: bool, caret_on: bool) {
        let text: String = self.chars.iter().collect();
        let layout = gfx.layout(&utf16(&text), Font::Ui, r.w.max(20.0), true);
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = layout.GetMetrics(&mut m);
        }
        // Keep the caret in view once the text outgrows the box.
        self.layout = Some((layout.clone(), r.x, r.y - self.scroll));
        if let Some((_, cy, ch)) = self.caret_point(self.cursor) {
            if cy - self.scroll < 0.0 {
                self.scroll = cy;
            } else if cy + ch - self.scroll > r.h {
                self.scroll = cy + ch - r.h;
            }
        }
        self.scroll = self.scroll.clamp(0.0, (m.height - r.h).max(0.0));
        let oy = r.y - self.scroll;
        self.layout = Some((layout.clone(), r.x, oy));
        gfx.push_clip(Rect::new(r.x - 2.0, r.y, r.w + 4.0, r.h));
        if self.chars.is_empty() {
            gfx.text(self.placeholder, Font::Ui, Rect::new(r.x, r.y, r.w, gfx.ui_line_h()), theme.text_dim, Align::Left);
        }
        let (a, b) = self.sel();
        if a != b && focused {
            let (ua, ub) = (self.u16_of(a), self.u16_of(b));
            let mut count = 0u32;
            let mut buf = vec![DWRITE_HIT_TEST_METRICS::default(); 16];
            unsafe {
                if layout.HitTestTextRange(ua, ub - ua, 0.0, 0.0, Some(&mut buf), &mut count).is_err() {
                    buf = vec![DWRITE_HIT_TEST_METRICS::default(); count as usize];
                    let _ = layout.HitTestTextRange(ua, ub - ua, 0.0, 0.0, Some(&mut buf), &mut count);
                }
            }
            for hm in buf.iter().take(count as usize) {
                gfx.fill(Rect::new(r.x + hm.left, oy + hm.top, hm.width.max(3.0), hm.height), theme.selection);
            }
        }
        gfx.draw_layout(&layout, r.x, oy, theme.text);
        if focused && caret_on {
            if let Some((cx, cy, ch)) = self.caret_point(self.cursor) {
                gfx.fill(Rect::new((r.x + cx).round(), oy + cy, 1.5, ch), theme.caret);
            }
        }
        gfx.pop_clip();
    }
}
