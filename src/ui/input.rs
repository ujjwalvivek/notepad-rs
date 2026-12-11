//! Single-line text input (find, replace, go to line, command palette).

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::DirectWrite::{IDWriteTextLayout, DWRITE_HIT_TEST_METRICS};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::editor::{char_class, CharClass};
use crate::gfx::{utf16, Align, Font, Gfx, Rect};
use crate::platform::{clipboard, window::Mods};
use crate::ui::theme::Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKey {
    /// Key used, text unchanged (caret moved...).
    Handled,
    /// Text changed.
    Changed,
    /// Not an input key: let the caller handle it.
    Ignored,
}

#[derive(Default)]
pub struct TextInput {
    chars: Vec<char>,
    cursor: usize,
    anchor: usize,
    scroll: f32,
    layout: Option<(IDWriteTextLayout, f32)>,
    pub placeholder: &'static str,
}

impl TextInput {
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
        self.chars = text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
        self.cursor = self.chars.len();
        self.anchor = 0;
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.chars.len();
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

    pub fn insert(&mut self, s: &str) {
        self.delete_sel();
        let new: Vec<char> = s.chars().filter(|c| *c != '\n' && *c != '\r').collect();
        let n = new.len();
        self.chars.splice(self.cursor..self.cursor, new);
        self.cursor += n;
        self.anchor = self.cursor;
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

    pub fn key(&mut self, hwnd: HWND, vk: u16, mods: Mods) -> InputKey {
        let k = VIRTUAL_KEY(vk);
        let (ctrl, shift) = (mods.ctrl && !mods.alt, mods.shift);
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
            VK_HOME => self.move_to(0, shift),
            VK_END => self.move_to(self.chars.len(), shift),
            VK_BACK => {
                if !self.delete_sel() {
                    if self.cursor == 0 {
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
                if !self.delete_sel() {
                    if self.cursor >= self.chars.len() {
                        return InputKey::Handled;
                    }
                    let to = if ctrl { self.word_right(self.cursor) } else { self.cursor + 1 };
                    self.chars.drain(self.cursor..to);
                }
                return InputKey::Changed;
            }
            _ if ctrl && k == VK_A => self.select_all(),
            _ if ctrl && (k == VK_C || k == VK_X) => {
                let (a, b) = self.sel();
                if a < b {
                    clipboard::set(hwnd, &self.chars[a..b].iter().collect::<String>());
                    if k == VK_X {
                        self.delete_sel();
                        return InputKey::Changed;
                    }
                }
            }
            _ if ctrl && k == VK_V => {
                if let Some(t) = clipboard::get(hwnd) {
                    self.insert(t.lines().next().unwrap_or(""));
                    return InputKey::Changed;
                }
            }
            _ => return InputKey::Ignored,
        }
        InputKey::Handled
    }

    pub fn char(&mut self, c: char) {
        let mut buf = [0u8; 4];
        self.insert(c.encode_utf8(&mut buf));
    }

    pub fn click(&mut self, x: f32, shift: bool, clicks: u32) {
        if clicks >= 2 {
            self.select_all();
            return;
        }
        let Some((layout, origin)) = &self.layout else { return };
        let mut trailing = windows::core::BOOL(0);
        let mut inside = windows::core::BOOL(0);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = layout.HitTestPoint(x - origin, 1.0, &mut trailing, &mut inside, &mut m);
        }
        let u = (m.textPosition + if trailing.as_bool() { m.length } else { 0 }) as usize;
        // UTF-16 -> char index.
        let mut acc = 0usize;
        let mut idx = self.chars.len();
        for (i, c) in self.chars.iter().enumerate() {
            if acc >= u {
                idx = i;
                break;
            }
            acc += c.len_utf16();
        }
        self.move_to(idx, shift);
    }

    pub fn paint(&mut self, gfx: &Gfx, theme: &Theme, r: Rect, focused: bool, caret_on: bool) {
        gfx.fill(r, theme.input_bg);
        gfx.outline(r, if focused { theme.accent } else { theme.border_strong });
        self.paint_text(gfx, theme, r, focused, caret_on);
    }

    /// Borderless variant (the command bar's input).
    pub fn paint_plain(&mut self, gfx: &Gfx, theme: &Theme, r: Rect, focused: bool, caret_on: bool) {
        self.paint_text(gfx, theme, r, focused, caret_on);
    }

    fn paint_text(&mut self, gfx: &Gfx, theme: &Theme, r: Rect, focused: bool, caret_on: bool) {
        let inner = r.inset(8.0, 0.0);
        if self.chars.is_empty() {
            gfx.text(self.placeholder, Font::Ui, inner, theme.text_dim, Align::Left);
        }
        let text: String = self.chars.iter().collect();
        let u = utf16(&text);
        let layout = gfx.layout(&u, Font::Ui, 100_000.0, false);
        let x_of = |idx: usize| -> f32 {
            let pos: usize = self.chars[..idx].iter().map(|c| c.len_utf16()).sum();
            let (mut x, mut y) = (0.0f32, 0.0f32);
            let mut m = DWRITE_HIT_TEST_METRICS::default();
            unsafe {
                let _ = layout.HitTestTextPosition(pos as u32, false, &mut x, &mut y, &mut m);
            }
            x
        };
        let caret_x = x_of(self.cursor);
        if caret_x - self.scroll > inner.w - 4.0 {
            self.scroll = caret_x - inner.w + 4.0;
        } else if caret_x < self.scroll {
            self.scroll = caret_x;
        }
        let origin = inner.x - self.scroll;
        // Vertically center the text line.
        let text_y = r.y + (r.h - 16.0) / 2.0 - 1.0;
        gfx.push_clip(inner);
        let (a, b) = self.sel();
        if a != b && focused {
            let (xa, xb) = (x_of(a), x_of(b));
            gfx.fill(Rect::new(origin + xa, r.y + 4.0, xb - xa, r.h - 8.0), theme.selection);
        }
        gfx.draw_layout(&layout, origin, text_y, theme.text);
        if focused && caret_on {
            gfx.fill(Rect::new((origin + caret_x).round(), r.y + 6.0, 1.5, r.h - 12.0), theme.caret);
        }
        gfx.pop_clip();
        self.layout = Some((layout, origin));
    }
}
