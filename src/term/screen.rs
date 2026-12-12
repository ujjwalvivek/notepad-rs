//! The terminal screen: a cell grid driven by VT sequences (parsed by
//! `vte`), with scrollback, the alternate screen, scroll regions and SGR
//! colors. Only what ConPTY and everyday CLI tools emit; no reflow.

use std::collections::VecDeque;
use std::path::PathBuf;

use vte::{Params, Perform};

pub const SCROLLBACK: usize = 10_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Col {
    #[default]
    Default,
    Idx(u8),
    Rgb(u8, u8, u8),
}

pub const BOLD: u8 = 1;
pub const DIM: u8 = 2;
pub const ITALIC: u8 = 4;
pub const UNDERLINE: u8 = 8;
pub const INVERSE: u8 = 16;
pub const HIDDEN: u8 = 32;
pub const STRIKE: u8 = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Attr {
    pub fg: Col,
    pub bg: Col,
    pub flags: u8,
}

/// `c == '\0'` marks the right half of a wide character.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cell {
    pub c: char,
    pub a: Attr,
}

impl Cell {
    fn blank(a: Attr) -> Cell {
        // Erased cells keep only the background (BCE).
        Cell { c: ' ', a: Attr { fg: Col::Default, bg: a.bg, flags: 0 } }
    }
}

/// A prompt line (shell integration, OSC 133): how its command ended.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mark {
    /// None until the command finishes (or when the line was empty).
    pub exit: Option<i32>,
    pub ms: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub cells: Vec<Cell>,
    /// Continues on the next line (soft wrap): joined when copying.
    pub wrapped: bool,
    pub mark: Option<Mark>,
}

impl Line {
    fn new(cols: usize, a: Attr) -> Line {
        Line { cells: vec![Cell::blank(a); cols], wrapped: false, mark: None }
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        self.cells.iter().filter(|c| c.c != '\0').map(|c| c.c).collect::<String>().trim_end().to_string()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CursorShape {
    Block,
    Underline,
    Bar,
}

#[derive(Clone, Copy, Default)]
struct Saved {
    x: usize,
    y: usize,
    attr: Attr,
    origin: bool,
}

pub struct Screen {
    pub cols: usize,
    pub rows: usize,
    lines: Vec<Line>,
    /// The main screen while the alternate one is shown.
    main: Option<Vec<Line>>,
    pub scrollback: VecDeque<Line>,
    /// Lines ever dropped off the top of the scrollback (stable line ids).
    pub dropped: u64,
    pub x: usize,
    pub y: usize,
    wrap_pending: bool,
    attr: Attr,
    top: usize,
    bottom: usize,
    saved: Saved,
    saved_alt: Saved,
    tabs: Vec<bool>,
    last_char: char,
    graphics: bool,
    // Modes.
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    pub cursor_visible: bool,
    pub cursor_shape: CursorShape,
    autowrap: bool,
    origin: bool,
    // Reported state.
    pub title: String,
    pub cwd: Option<PathBuf>,
    pub bell: bool,
    /// Stable id of the latest prompt line (its command's result lands there).
    last_prompt: Option<u64>,
    /// Bytes to send back (device status reports).
    pub replies: Vec<u8>,
    /// Bumped on every change (repaint, follow-output).
    pub version: u64,
}

impl Screen {
    pub fn new(cols: usize, rows: usize) -> Screen {
        let (cols, rows) = (cols.max(2), rows.max(2));
        Screen {
            cols,
            rows,
            lines: (0..rows).map(|_| Line::new(cols, Attr::default())).collect(),
            main: None,
            scrollback: VecDeque::new(),
            dropped: 0,
            x: 0,
            y: 0,
            wrap_pending: false,
            attr: Attr::default(),
            top: 0,
            bottom: rows - 1,
            saved: Saved::default(),
            saved_alt: Saved::default(),
            tabs: (0..cols).map(|i| i % 8 == 0).collect(),
            last_char: ' ',
            graphics: false,
            app_cursor: false,
            bracketed_paste: false,
            cursor_visible: true,
            cursor_shape: CursorShape::Bar,
            autowrap: true,
            origin: false,
            title: String::new(),
            cwd: None,
            bell: false,
            last_prompt: None,
            replies: Vec::new(),
            version: 0,
        }
    }

    pub fn alt_screen(&self) -> bool {
        self.main.is_some()
    }

    pub fn line(&self, y: usize) -> &Line {
        &self.lines[y]
    }

    fn any_line_mut(&mut self, i: usize) -> Option<&mut Line> {
        if i < self.scrollback.len() {
            self.scrollback.get_mut(i)
        } else {
            self.lines.get_mut(i - self.scrollback.len())
        }
    }

    /// Line `i` of scrollback followed by the screen.
    pub fn any_line(&self, i: usize) -> Option<&Line> {
        if i < self.scrollback.len() {
            self.scrollback.get(i)
        } else {
            self.lines.get(i - self.scrollback.len())
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        let (cols, rows) = (cols.max(2), rows.max(2));
        if cols == self.cols && rows == self.rows {
            return;
        }
        let fit = |lines: &mut Vec<Line>| {
            for l in lines.iter_mut() {
                l.cells.resize(cols, Cell::blank(Attr::default()));
                if let Some(c) = l.cells.last_mut() {
                    if is_wide(c.c) {
                        *c = Cell::blank(Attr::default());
                    }
                }
            }
        };
        // Shrinking pushes the top into scrollback, keeping the cursor row;
        // growing pulls it back.
        if rows < self.rows {
            let excess = self.rows - rows;
            let below = self.rows - 1 - self.y;
            let trim_bottom = below.min(excess);
            self.lines.truncate(self.rows - trim_bottom);
            let from_top = excess - trim_bottom;
            for l in self.lines.drain(..from_top).collect::<Vec<_>>() {
                if self.main.is_none() {
                    self.push_scrollback(l);
                }
            }
            self.y -= from_top;
        } else if rows > self.rows {
            let mut extra = rows - self.rows;
            while extra > 0 && self.main.is_none() {
                let Some(l) = self.scrollback.pop_back() else { break };
                self.lines.insert(0, l);
                self.y += 1;
                extra -= 1;
            }
            while self.lines.len() < rows {
                self.lines.push(Line::new(cols, Attr::default()));
            }
        }
        fit(&mut self.lines);
        if let Some(main) = &mut self.main {
            main.resize(rows, Line::new(cols, Attr::default()));
            fit(main);
        }
        for l in self.scrollback.iter_mut() {
            if l.cells.len() < cols {
                l.cells.resize(cols, Cell::blank(Attr::default()));
            }
        }
        self.cols = cols;
        self.rows = rows;
        self.top = 0;
        self.bottom = rows - 1;
        self.tabs = (0..cols).map(|i| i % 8 == 0).collect();
        self.x = self.x.min(cols - 1);
        self.y = self.y.min(rows - 1);
        self.wrap_pending = false;
        self.version += 1;
    }

    fn push_scrollback(&mut self, l: Line) {
        self.scrollback.push_back(l);
        if self.scrollback.len() > SCROLLBACK {
            self.scrollback.pop_front();
            self.dropped += 1;
        }
    }

    pub fn clear_scrollback(&mut self) {
        self.dropped += self.scrollback.len() as u64;
        self.scrollback.clear();
        self.version += 1;
    }

    // ------------------------------------------------------------ editing

    fn scroll_up(&mut self, n: usize) {
        let n = n.min(self.bottom + 1 - self.top);
        for _ in 0..n {
            let l = self.lines.remove(self.top);
            if self.top == 0 && self.main.is_none() {
                self.push_scrollback(l);
            }
            self.lines.insert(self.bottom, Line::new(self.cols, self.attr));
        }
    }

    fn scroll_down(&mut self, n: usize) {
        let n = n.min(self.bottom + 1 - self.top);
        for _ in 0..n {
            self.lines.remove(self.bottom);
            self.lines.insert(self.top, Line::new(self.cols, self.attr));
        }
    }

    fn index(&mut self) {
        if self.y == self.bottom {
            self.scroll_up(1);
        } else if self.y + 1 < self.rows {
            self.y += 1;
        }
    }

    fn reverse_index(&mut self) {
        if self.y == self.top {
            self.scroll_down(1);
        } else if self.y > 0 {
            self.y -= 1;
        }
    }

    fn goto(&mut self, x: usize, y: usize) {
        let (lo, hi) = if self.origin { (self.top, self.bottom) } else { (0, self.rows - 1) };
        self.x = x.min(self.cols - 1);
        self.y = (y + if self.origin { self.top } else { 0 }).clamp(lo, hi);
        self.wrap_pending = false;
    }

    fn erase(&mut self, y: usize, from: usize, to: usize) {
        let blank = Cell::blank(self.attr);
        let line = &mut self.lines[y];
        let to = to.min(line.cells.len());
        for c in &mut line.cells[from.min(to)..to] {
            *c = blank;
        }
        // Never leave half a wide character behind.
        if from > 0 && from < line.cells.len() && line.cells[from].c == '\0' {
            line.cells[from - 1] = blank;
        }
        if to < line.cells.len() && line.cells[to].c == '\0' {
            line.cells[to] = blank;
        }
        if to >= self.cols {
            line.wrapped = false;
        }
    }

    fn put(&mut self, c: char) {
        let w = char_width(c);
        if w == 0 {
            return;
        }
        if self.wrap_pending {
            if self.autowrap {
                self.lines[self.y].wrapped = true;
                self.x = 0;
                self.index();
            }
            self.wrap_pending = false;
        }
        if w == 2 && self.x + 1 >= self.cols {
            if !self.autowrap {
                return;
            }
            let blank = Cell::blank(self.attr);
            self.lines[self.y].cells[self.x] = blank;
            self.lines[self.y].wrapped = true;
            self.x = 0;
            self.index();
        }
        let (x, y, a) = (self.x, self.y, self.attr);
        let blank = Cell::blank(a);
        let cells = &mut self.lines[y].cells;
        if cells[x].c == '\0' && x > 0 {
            cells[x - 1] = blank;
        }
        if is_wide(cells[x].c) && x + 1 < cells.len() {
            cells[x + 1] = blank;
        }
        cells[x] = Cell { c, a };
        if w == 2 {
            if x + 2 < cells.len() && cells[x + 1].c != '\0' && is_wide(cells[x + 1].c) {
                cells[x + 2] = blank;
            }
            cells[x + 1] = Cell { c: '\0', a };
        }
        self.last_char = c;
        if x + w >= self.cols {
            self.x = self.cols - 1;
            self.wrap_pending = true;
        } else {
            self.x = x + w;
        }
    }

    fn insert_chars(&mut self, n: usize) {
        let (x, y) = (self.x, self.y);
        let blank = Cell::blank(self.attr);
        let cells = &mut self.lines[y].cells;
        let n = n.min(cells.len() - x);
        for _ in 0..n {
            cells.pop();
            cells.insert(x, blank);
        }
    }

    fn delete_chars(&mut self, n: usize) {
        let (x, y) = (self.x, self.y);
        let blank = Cell::blank(self.attr);
        let cells = &mut self.lines[y].cells;
        let n = n.min(cells.len() - x);
        for _ in 0..n {
            cells.remove(x);
            cells.push(blank);
        }
    }

    fn enter_alt(&mut self, save_cursor: bool) {
        if self.main.is_some() {
            return;
        }
        if save_cursor {
            self.saved_alt = Saved { x: self.x, y: self.y, attr: self.attr, origin: self.origin };
        }
        let fresh = (0..self.rows).map(|_| Line::new(self.cols, Attr::default())).collect();
        self.main = Some(std::mem::replace(&mut self.lines, fresh));
        self.top = 0;
        self.bottom = self.rows - 1;
    }

    fn leave_alt(&mut self, restore_cursor: bool) {
        if let Some(main) = self.main.take() {
            self.lines = main;
            self.top = 0;
            self.bottom = self.rows - 1;
            if restore_cursor {
                let s = self.saved_alt;
                self.x = s.x.min(self.cols - 1);
                self.y = s.y.min(self.rows - 1);
                self.attr = s.attr;
                self.origin = s.origin;
            }
            self.wrap_pending = false;
        }
    }

    fn reset(&mut self) {
        let (cols, rows) = (self.cols, self.rows);
        let (title, cwd, dropped) = (std::mem::take(&mut self.title), self.cwd.take(), self.dropped);
        let scrollback = std::mem::take(&mut self.scrollback);
        *self = Screen::new(cols, rows);
        self.title = title;
        self.cwd = cwd;
        self.scrollback = scrollback;
        self.dropped = dropped;
    }

    fn set_mode(&mut self, private: bool, mode: u16, on: bool) {
        if !private {
            return;
        }
        match mode {
            1 => self.app_cursor = on,
            6 => {
                self.origin = on;
                self.goto(0, 0);
            }
            7 => self.autowrap = on,
            25 => self.cursor_visible = on,
            47 | 1047 => {
                if on {
                    self.enter_alt(false)
                } else {
                    self.leave_alt(false)
                }
            }
            1048 => {
                if on {
                    self.saved = Saved { x: self.x, y: self.y, attr: self.attr, origin: self.origin };
                } else {
                    self.restore_cursor();
                }
            }
            1049 => {
                if on {
                    self.enter_alt(true)
                } else {
                    self.leave_alt(true)
                }
            }
            2004 => self.bracketed_paste = on,
            _ => {}
        }
    }

    fn restore_cursor(&mut self) {
        let s = self.saved;
        self.x = s.x.min(self.cols - 1);
        self.y = s.y.min(self.rows - 1);
        self.attr = s.attr;
        self.origin = s.origin;
        self.wrap_pending = false;
    }

    fn sgr(&mut self, params: &Params) {
        let mut it = params.iter();
        let mut any = false;
        while let Some(p) = it.next() {
            any = true;
            let code = p[0];
            match code {
                0 => self.attr = Attr::default(),
                1 => self.attr.flags |= BOLD,
                2 => self.attr.flags |= DIM,
                3 => self.attr.flags |= ITALIC,
                4 => {
                    if p.get(1) == Some(&0) {
                        self.attr.flags &= !UNDERLINE
                    } else {
                        self.attr.flags |= UNDERLINE
                    }
                }
                7 => self.attr.flags |= INVERSE,
                8 => self.attr.flags |= HIDDEN,
                9 => self.attr.flags |= STRIKE,
                21 => self.attr.flags |= UNDERLINE,
                22 => self.attr.flags &= !(BOLD | DIM),
                23 => self.attr.flags &= !ITALIC,
                24 => self.attr.flags &= !UNDERLINE,
                27 => self.attr.flags &= !INVERSE,
                28 => self.attr.flags &= !HIDDEN,
                29 => self.attr.flags &= !STRIKE,
                30..=37 => self.attr.fg = Col::Idx((code - 30) as u8),
                39 => self.attr.fg = Col::Default,
                40..=47 => self.attr.bg = Col::Idx((code - 40) as u8),
                49 => self.attr.bg = Col::Default,
                90..=97 => self.attr.fg = Col::Idx((code - 90 + 8) as u8),
                100..=107 => self.attr.bg = Col::Idx((code - 100 + 8) as u8),
                38 | 48 | 58 => {
                    // 38;5;n / 38;2;r;g;b, or the colon forms 38:5:n / 38:2::r:g:b.
                    let col = if p.len() > 1 {
                        match p[1] {
                            5 if p.len() > 2 => Some(Col::Idx(p[2] as u8)),
                            2 if p.len() >= 5 => {
                                let o = p.len() - 3;
                                Some(Col::Rgb(p[o] as u8, p[o + 1] as u8, p[o + 2] as u8))
                            }
                            _ => None,
                        }
                    } else {
                        match it.next().map(|q| q[0]) {
                            Some(5) => it.next().map(|q| Col::Idx(q[0] as u8)),
                            Some(2) => {
                                let r = it.next().map(|q| q[0]).unwrap_or(0);
                                let g = it.next().map(|q| q[0]).unwrap_or(0);
                                let b = it.next().map(|q| q[0]).unwrap_or(0);
                                Some(Col::Rgb(r as u8, g as u8, b as u8))
                            }
                            _ => None,
                        }
                    };
                    if let Some(col) = col {
                        match code {
                            38 => self.attr.fg = col,
                            48 => self.attr.bg = col,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if !any {
            self.attr = Attr::default();
        }
    }
}

fn arg(params: &Params, i: usize, default: usize) -> usize {
    match params.iter().nth(i).map(|p| p[0]) {
        Some(0) | None => default,
        Some(n) => n as usize,
    }
}

impl Perform for Screen {
    fn print(&mut self, c: char) {
        let c = if self.graphics { dec_graphics(c) } else { c };
        self.put(c);
        self.version += 1;
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x07 => self.bell = true,
            0x08 => {
                self.x = self.x.saturating_sub(1);
                self.wrap_pending = false;
            }
            0x09 => {
                let mut x = self.x + 1;
                while x < self.cols - 1 && !self.tabs[x] {
                    x += 1;
                }
                self.x = x.min(self.cols - 1);
                self.wrap_pending = false;
            }
            0x0A..=0x0C => {
                self.index();
                self.wrap_pending = false;
            }
            0x0D => {
                self.x = 0;
                self.wrap_pending = false;
            }
            0x0E => self.graphics = true,
            0x0F => self.graphics = false,
            _ => {}
        }
        self.version += 1;
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], _ignore: bool, action: char) {
        let private = intermediates.first() == Some(&b'?');
        let (cols, rows) = (self.cols, self.rows);
        match (action, intermediates) {
            ('A', []) => {
                let top = if self.y >= self.top { self.top } else { 0 };
                self.y = self.y.saturating_sub(arg(params, 0, 1)).max(top);
                self.wrap_pending = false;
            }
            ('B' | 'e', []) => {
                let bottom = if self.y <= self.bottom { self.bottom } else { rows - 1 };
                self.y = (self.y + arg(params, 0, 1)).min(bottom);
                self.wrap_pending = false;
            }
            ('C' | 'a', []) => {
                self.x = (self.x + arg(params, 0, 1)).min(cols - 1);
                self.wrap_pending = false;
            }
            ('D', []) => {
                self.x = self.x.saturating_sub(arg(params, 0, 1));
                self.wrap_pending = false;
            }
            ('E', []) => {
                self.y = (self.y + arg(params, 0, 1)).min(rows - 1);
                self.x = 0;
                self.wrap_pending = false;
            }
            ('F', []) => {
                self.y = self.y.saturating_sub(arg(params, 0, 1));
                self.x = 0;
                self.wrap_pending = false;
            }
            ('G' | '`', []) => {
                self.x = (arg(params, 0, 1) - 1).min(cols - 1);
                self.wrap_pending = false;
            }
            ('H' | 'f', []) => self.goto(arg(params, 1, 1) - 1, arg(params, 0, 1) - 1),
            ('d', []) => {
                let x = self.x;
                self.goto(x, arg(params, 0, 1) - 1);
            }
            ('J', _) => {
                let y = self.y;
                match arg(params, 0, 0) {
                    0 => {
                        let x = self.x;
                        self.erase(y, x, cols);
                        for r in y + 1..rows {
                            self.erase(r, 0, cols);
                        }
                    }
                    1 => {
                        for r in 0..y {
                            self.erase(r, 0, cols);
                        }
                        let x = self.x;
                        self.erase(y, 0, x + 1);
                    }
                    2 => {
                        for r in 0..rows {
                            self.erase(r, 0, cols);
                            self.lines[r].mark = None;
                        }
                    }
                    3 => self.clear_scrollback(),
                    _ => {}
                }
            }
            ('K', _) => {
                let (x, y) = (self.x, self.y);
                match arg(params, 0, 0) {
                    0 => self.erase(y, x, cols),
                    1 => self.erase(y, 0, x + 1),
                    2 => self.erase(y, 0, cols),
                    _ => {}
                }
            }
            ('L', []) if (self.top..=self.bottom).contains(&self.y) => {
                let n = arg(params, 0, 1).min(self.bottom + 1 - self.y);
                for _ in 0..n {
                    self.lines.remove(self.bottom);
                    self.lines.insert(self.y, Line::new(cols, self.attr));
                }
                self.x = 0;
            }
            ('M', []) if (self.top..=self.bottom).contains(&self.y) => {
                let n = arg(params, 0, 1).min(self.bottom + 1 - self.y);
                for _ in 0..n {
                    self.lines.remove(self.y);
                    self.lines.insert(self.bottom, Line::new(cols, self.attr));
                }
                self.x = 0;
            }
            ('@', []) => self.insert_chars(arg(params, 0, 1)),
            ('P', []) => self.delete_chars(arg(params, 0, 1)),
            ('X', []) => {
                let (x, y) = (self.x, self.y);
                let n = arg(params, 0, 1);
                self.erase(y, x, x + n);
            }
            ('S', []) => self.scroll_up(arg(params, 0, 1)),
            ('T', []) => self.scroll_down(arg(params, 0, 1)),
            ('b', []) => {
                let c = self.last_char;
                for _ in 0..arg(params, 0, 1).min(cols * rows) {
                    self.put(c);
                }
            }
            ('I', []) => {
                for _ in 0..arg(params, 0, 1) {
                    self.execute(0x09);
                }
            }
            ('Z', []) => {
                for _ in 0..arg(params, 0, 1) {
                    let mut x = self.x.saturating_sub(1);
                    while x > 0 && !self.tabs[x] {
                        x -= 1;
                    }
                    self.x = x;
                }
            }
            ('g', []) => match arg(params, 0, 0) {
                0 => {
                    let x = self.x;
                    self.tabs[x] = false;
                }
                3 => self.tabs.iter_mut().for_each(|t| *t = false),
                _ => {}
            },
            ('r', []) => {
                let top = arg(params, 0, 1) - 1;
                let bottom = arg(params, 1, rows) - 1;
                if top < bottom && bottom < rows {
                    self.top = top;
                    self.bottom = bottom;
                    self.goto(0, 0);
                }
            }
            ('m', []) => self.sgr(params),
            ('h', _) | ('l', _) => {
                for p in params.iter() {
                    self.set_mode(private, p[0], action == 'h');
                }
            }
            ('n', []) => match arg(params, 0, 0) {
                5 => self.replies.extend_from_slice(b"\x1b[0n"),
                6 => {
                    let s = format!("\x1b[{};{}R", self.y + 1, self.x + 1);
                    self.replies.extend_from_slice(s.as_bytes());
                }
                _ => {}
            },
            ('c', []) => self.replies.extend_from_slice(b"\x1b[?62;22c"),
            ('c', [b'>']) => self.replies.extend_from_slice(b"\x1b[>0;10;1c"),
            ('s', []) => self.saved = Saved { x: self.x, y: self.y, attr: self.attr, origin: self.origin },
            ('u', []) => self.restore_cursor(),
            ('q', [b' ']) => {
                self.cursor_shape = match arg(params, 0, 1) {
                    3 | 4 => CursorShape::Underline,
                    5 | 6 => CursorShape::Bar,
                    _ => CursorShape::Block,
                }
            }
            ('p', [b'!']) => self.reset(),
            _ => {}
        }
        self.version += 1;
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        match (intermediates, byte) {
            ([], b'7') => self.saved = Saved { x: self.x, y: self.y, attr: self.attr, origin: self.origin },
            ([], b'8') => self.restore_cursor(),
            ([], b'D') => self.index(),
            ([], b'E') => {
                self.x = 0;
                self.index();
            }
            ([], b'M') => self.reverse_index(),
            ([], b'H') => {
                let x = self.x;
                self.tabs[x] = true;
            }
            ([], b'c') => self.reset(),
            ([b'('], b'0') => self.graphics = true,
            ([b'('], _) => self.graphics = false,
            _ => {}
        }
        self.version += 1;
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        let s = |i: usize| params.get(i).map(|p| String::from_utf8_lossy(p).into_owned()).unwrap_or_default();
        match s(0).as_str() {
            "0" | "2" => self.title = params[1..].iter().map(|p| String::from_utf8_lossy(p)).collect::<Vec<_>>().join(";"),
            // file://host/C:/path (OSC 7) or OSC 9;9;"C:\path" (Windows Terminal).
            "7" => {
                let uri = s(1);
                if let Some(rest) = uri.strip_prefix("file://") {
                    let path = rest.find('/').map(|i| &rest[i..]).unwrap_or("");
                    let path = percent_decode(path.trim_start_matches('/'));
                    if !path.is_empty() {
                        self.cwd = Some(PathBuf::from(path.replace('/', "\\")));
                    }
                }
            }
            // Shell integration: A = prompt starts here; D;exit;ms = the
            // command typed at the last prompt finished.
            "133" => match s(1).as_str() {
                "A" if self.main.is_none() => {
                    let y = self.y;
                    self.lines[y].mark = Some(Mark::default());
                    self.last_prompt = Some(self.dropped + (self.scrollback.len() + y) as u64);
                }
                "D" => {
                    let exit = s(2).parse::<i32>().ok();
                    let ms = s(3).parse::<u32>().ok();
                    if let Some(id) = self.last_prompt.take() {
                        if let Some(i) = id.checked_sub(self.dropped) {
                            if let Some(line) = self.any_line_mut(i as usize) {
                                if let Some(m) = &mut line.mark {
                                    m.exit = exit;
                                    m.ms = ms;
                                }
                            }
                        }
                    }
                }
                _ => {}
            },
            "9" if s(1) == "9" => {
                let p = s(2);
                let p = p.trim_matches('"');
                if !p.is_empty() {
                    self.cwd = Some(PathBuf::from(p));
                }
            }
            _ => {}
        }
        self.version += 1;
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..(i + 3).min(s.len())], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// DEC special graphics (line drawing via `ESC ( 0`).
fn dec_graphics(c: char) -> char {
    match c {
        'j' => '┘',
        'k' => '┐',
        'l' => '┌',
        'm' => '└',
        'n' => '┼',
        'q' => '─',
        't' => '├',
        'u' => '┤',
        'v' => '┴',
        'w' => '┬',
        'x' => '│',
        'a' => '▒',
        '`' => '◆',
        'f' => '°',
        'g' => '±',
        '~' => '·',
        _ => c,
    }
}

fn is_wide(c: char) -> bool {
    char_width(c) == 2
}

/// Columns a character takes: 0 (combining), 1, or 2 (East Asian wide,
/// emoji). A compact table; ConPTY repositions the cursor if we disagree.
pub fn char_width(c: char) -> usize {
    let u = c as u32;
    if u < 0x300 {
        return if u == 0 { 0 } else { 1 };
    }
    if (0x300..=0x36F).contains(&u)
        || (0x200B..=0x200F).contains(&u)
        || (0x20D0..=0x20FF).contains(&u)
        || (0xFE00..=0xFE0F).contains(&u)
        || (0xFE20..=0xFE2F).contains(&u)
        || u == 0x200D
    {
        return 0;
    }
    let wide = (0x1100..=0x115F).contains(&u)
        || (0x231A..=0x231B).contains(&u)
        || (0x23E9..=0x23EC).contains(&u)
        || (0x25FD..=0x25FE).contains(&u)
        || (0x2614..=0x2615).contains(&u)
        || (0x2648..=0x2653).contains(&u)
        || (0x26AA..=0x26AB).contains(&u)
        || (0x26BD..=0x26BE).contains(&u)
        || (0x26C4..=0x26C5).contains(&u)
        || u == 0x26A1
        || u == 0x26D4
        || u == 0x26EA
        || (0x26F2..=0x26F5).contains(&u)
        || u == 0x26FA
        || u == 0x26FD
        || u == 0x2705
        || (0x270A..=0x270B).contains(&u)
        || u == 0x2728
        || u == 0x274C
        || u == 0x274E
        || (0x2753..=0x2755).contains(&u)
        || u == 0x2757
        || (0x2795..=0x2797).contains(&u)
        || u == 0x27B0
        || u == 0x27BF
        || (0x2B1B..=0x2B1C).contains(&u)
        || u == 0x2B50
        || u == 0x2B55
        || (0x2E80..=0x303E).contains(&u)
        || (0x3041..=0x33FF).contains(&u)
        || (0x3400..=0x4DBF).contains(&u)
        || (0x4E00..=0x9FFF).contains(&u)
        || (0xA000..=0xA4CF).contains(&u)
        || (0xAC00..=0xD7A3).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFE30..=0xFE4F).contains(&u)
        || (0xFF00..=0xFF60).contains(&u)
        || (0xFFE0..=0xFFE6).contains(&u)
        || (0x1F300..=0x1F64F).contains(&u)
        || (0x1F680..=0x1F6FF).contains(&u)
        || (0x1F900..=0x1F9FF).contains(&u)
        || (0x1FA70..=0x1FAFF).contains(&u)
        || (0x20000..=0x3FFFD).contains(&u);
    if wide {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(s: &mut Screen, bytes: &str) {
        let mut p = vte::Parser::new();
        p.advance(s, bytes.as_bytes());
    }

    #[test]
    fn prints_wraps_and_scrolls_into_history() {
        let mut s = Screen::new(5, 2);
        feed(&mut s, "abcdefg\r\nxy\r\nz");
        assert_eq!(s.scrollback.len(), 2);
        assert_eq!(s.scrollback[0].text(), "abcde");
        assert!(s.scrollback[0].wrapped);
        assert_eq!(s.scrollback[1].text(), "fg");
        assert_eq!(s.line(0).text(), "xy");
        assert_eq!(s.line(1).text(), "z");
        // Third line pushed "fg" up as well once "z" needed a row.
        let mut s2 = Screen::new(5, 2);
        feed(&mut s2, "a\r\nb\r\nc");
        assert_eq!(s2.scrollback.len(), 1);
        assert_eq!(s2.line(1).text(), "c");
    }

    #[test]
    fn cursor_moves_and_erases() {
        let mut s = Screen::new(10, 3);
        feed(&mut s, "hello\x1b[1;3HX\x1b[2;1Hworld\x1b[1;4H\x1b[K");
        assert_eq!(s.line(0).text(), "heX");
        assert_eq!(s.line(1).text(), "world");
        feed(&mut s, "\x1b[2J");
        assert_eq!(s.line(1).text(), "");
    }

    #[test]
    fn colors_and_alt_screen() {
        let mut s = Screen::new(10, 3);
        feed(&mut s, "\x1b[1;31mR\x1b[38;2;1;2;3mT\x1b[38:5:200mI\x1b[0mn");
        let c = &s.line(0).cells;
        assert_eq!(c[0].a.fg, Col::Idx(1));
        assert!(c[0].a.flags & BOLD != 0);
        assert_eq!(c[1].a.fg, Col::Rgb(1, 2, 3));
        assert_eq!(c[2].a.fg, Col::Idx(200));
        assert_eq!(c[3].a, Attr::default());
        feed(&mut s, "\x1b[?1049hvim\x1b[?1049l");
        assert_eq!(s.line(0).text(), "RTIn");
        assert!(!s.alt_screen());
    }

    #[test]
    fn wide_chars_take_two_cells() {
        let mut s = Screen::new(6, 2);
        feed(&mut s, "a中b");
        let c = &s.line(0).cells;
        assert_eq!((c[1].c, c[2].c, c[3].c), ('中', '\0', 'b'));
        assert_eq!(s.line(0).text(), "a中b");
    }

    #[test]
    fn reports_cursor_and_reads_cwd() {
        let mut s = Screen::new(10, 3);
        feed(&mut s, "\x1b[2;4H\x1b[6n\x1b]9;9;\"C:\\work\"\x07\x1b]0;pwsh\x07");
        assert_eq!(s.replies, b"\x1b[2;4R");
        assert_eq!(s.cwd.as_deref(), Some(std::path::Path::new("C:\\work")));
        assert_eq!(s.title, "pwsh");
        feed(&mut s, "\x1b]7;file://host/C:/My%20Dir\x07");
        assert_eq!(s.cwd.as_deref(), Some(std::path::Path::new("C:\\My Dir")));
    }

    #[test]
    fn prompt_marks_get_their_result() {
        let mut s = Screen::new(20, 4);
        feed(&mut s, "\x1b]133;A\x07> ls\r\nout\r\n\x1b]133;D;2;1500\x07\x1b]133;A\x07> ");
        assert_eq!(s.line(0).mark, Some(Mark { exit: Some(2), ms: Some(1500) }));
        assert_eq!(s.line(1).mark, None);
        assert_eq!(s.line(2).mark, Some(Mark::default()));
    }

    #[test]
    fn scroll_region_keeps_outside_rows() {
        let mut s = Screen::new(4, 4);
        feed(&mut s, "a\r\nb\r\nc\r\nd\x1b[2;3r\x1b[3;1H\n");
        assert_eq!(s.line(0).text(), "a");
        assert_eq!(s.line(1).text(), "c");
        assert_eq!(s.line(2).text(), "");
        assert_eq!(s.line(3).text(), "d");
        assert!(s.scrollback.is_empty());
    }
}
