//! The editor: a buffer plus everything about viewing and editing it
//! (selections, scroll, folds, bookmarks, wrap, search state).
//!
//! Editing operations here are pure text logic over char offsets; anything
//! that needs text layout (vertical movement, hit testing, painting) lives
//! in `view.rs`.

pub mod view;

use crate::text::buffer::{carets_after, normalize, Buffer, EditKind, Selection};
use crate::text::search;
use crate::text::syntax::{self, Lang, Syntax};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharClass {
    Space,
    Word,
    Punct,
    Newline,
}

pub fn char_class(c: char) -> CharClass {
    if c == '\n' {
        CharClass::Newline
    } else if c.is_whitespace() {
        CharClass::Space
    } else if c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Scroll {
    /// Buffer line shown at the top (always a visible, unfolded line).
    pub line: usize,
    /// Pixels of that line scrolled above the viewport (0 <= offset < height).
    pub offset: f32,
    /// Horizontal scroll (no-wrap mode).
    pub x: f32,
}

/// Find results cached for one query + buffer version.
#[derive(Default)]
pub struct SearchState {
    pub key: Option<(String, search::SearchOptions, u64)>,
    pub matches: Vec<Range<usize>>,
    pub capped: bool,
    pub error: Option<String>,
}

/// Map a position through sorted, non-overlapping replacements.
pub fn map_pos(pos: usize, edits: &[(Range<usize>, String)]) -> usize {
    let mut delta: isize = 0;
    for (range, text) in edits {
        let inserted = text.chars().count() as isize;
        // Edits ending at or before pos shift it (inserts at pos push it right).
        if range.end <= pos {
            delta += inserted - (range.end - range.start) as isize;
        } else if range.start < pos {
            return (range.start as isize + delta + inserted) as usize;
        } else {
            break;
        }
    }
    (pos as isize + delta).max(0) as usize
}

/// One pane's view of a document (split view): carets, scroll, layouts.
/// The buffer, folds and bookmarks stay shared in the `Editor`.
pub struct ViewSnap {
    sels: Vec<Selection>,
    primary: usize,
    scroll: Scroll,
    view: view::ViewState,
}

pub struct Editor {
    pub buffer: Buffer,
    pub lang: &'static Lang,
    syntax: Option<Syntax>,
    syntax_tried: bool,
    /// Startup parse running off-thread: (buffer version, result).
    bg_parse: Option<(u64, std::sync::mpsc::Receiver<Option<tree_sitter::Tree>>)>,
    pub sels: Vec<Selection>,
    pub primary: usize,
    pub wrap: bool,
    pub tab_size: usize,
    pub hard_tabs: bool,
    /// Folded regions: (header line, last hidden line), sorted, disjoint.
    pub folds: Vec<(usize, usize)>,
    pub bookmarks: Vec<usize>,
    /// Expand selection: the selections it grew from, and what it grew to
    /// (shrinking only walks back while the selection is still that).
    expand_stack: Vec<Vec<Selection>>,
    expand_last: Vec<(usize, usize)>,
    pub scroll: Scroll,
    pub search: SearchState,
    /// Longest line seen (chars), for the horizontal scroll extent.
    pub max_line_chars: usize,
    pub view: view::ViewState,
    /// Draw secret-looking values as dots (app setting, per editor copy).
    pub mask_secrets: bool,
    /// Secrets pinned visible (hash of the secret text: survives edits
    /// elsewhere and line shifts).
    pub revealed: std::collections::HashSet<u64>,
    /// Pin enclosing definitions at the top while scrolling (app setting).
    pub sticky_scroll: bool,
    /// Git change markers (line, kind), sorted by line.
    pub git_marks: Vec<(usize, crate::text::diff::Mark)>,
}

impl Editor {
    pub fn new(text: &str, lang: &'static Lang) -> Self {
        let buffer = Buffer::new(text);
        let (hard_tabs, tab_size) = detect_indent(&buffer);
        let max_line_chars = if text.len() < 32 * 1024 * 1024 {
            text.split('\n').map(|l| l.len()).max().unwrap_or(0)
        } else {
            200
        };
        Self {
            buffer,
            lang,
            syntax: None,
            syntax_tried: false,
            bg_parse: None,
            sels: vec![Selection::caret(0)],
            primary: 0,
            wrap: false,
            tab_size,
            hard_tabs,
            folds: Vec::new(),
            bookmarks: Vec::new(),
            expand_stack: Vec::new(),
            expand_last: Vec::new(),
            scroll: Scroll::default(),
            search: SearchState::default(),
            max_line_chars,
            view: view::ViewState::default(),
            mask_secrets: true,
            revealed: Default::default(),
            sticky_scroll: true,
            git_marks: Vec::new(),
        }
    }

    pub fn set_language(&mut self, lang: &'static Lang) {
        self.lang = lang;
        self.syntax = None;
        self.syntax_tried = false;
        self.bg_parse = None;
        self.view.invalidate();
    }

    /// Start parsing off-thread (startup, before the first paint).
    pub fn parse_in_background(&mut self) {
        if !self.syntax_tried && self.bg_parse.is_none() {
            let rx = syntax::parse_in_background(self.lang, self.buffer.rope.clone());
            self.bg_parse = rx.map(|rx| (self.buffer.version(), rx));
        }
    }

    pub fn syntax(&mut self) -> Option<&mut Syntax> {
        if !self.syntax_tried {
            self.syntax_tried = true;
            let adopted = match self.bg_parse.take() {
                Some((version, rx)) if version == self.buffer.version() => rx
                    .recv()
                    .ok()
                    .flatten()
                    .and_then(|tree| Syntax::from_background(self.lang, &self.buffer.rope, tree)),
                _ => None,
            };
            self.syntax = adopted.or_else(|| Syntax::new(self.lang, &self.buffer.rope));
        }
        self.syntax.as_mut()
    }

    /// All definitions in the document (Go to Symbol).
    pub fn outline(&mut self) -> Vec<crate::text::outline::Symbol> {
        let rope = self.buffer.rope.clone();
        let lang = self.lang.id;
        if !crate::text::outline::supported(lang) {
            return Vec::new();
        }
        self.syntax().and_then(|s| s.tree(&rope)).map(|t| crate::text::outline::outline(t, &rope, lang)).unwrap_or_default()
    }

    /// Definitions enclosing `line` that start above it (sticky scroll).
    pub fn scopes_at(&mut self, line: usize) -> Vec<crate::text::outline::Symbol> {
        let rope = self.buffer.rope.clone();
        let lang = self.lang.id;
        if !crate::text::outline::supported(lang) {
            return Vec::new();
        }
        self.syntax().and_then(|s| s.tree(&rope)).map(|t| crate::text::outline::scopes_at(t, &rope, lang, line)).unwrap_or_default()
    }

    /// A copy of this view's carets + scroll for a second pane.
    pub fn snapshot(&self) -> ViewSnap {
        ViewSnap { sels: self.sels.clone(), primary: self.primary, scroll: self.scroll, view: view::ViewState::default() }
    }

    /// Swap the live view state with a parked pane's (split view). Carets
    /// are clamped: the other pane may have edited the buffer meanwhile.
    pub fn swap_view(&mut self, snap: &mut ViewSnap) {
        std::mem::swap(&mut self.sels, &mut snap.sels);
        std::mem::swap(&mut self.primary, &mut snap.primary);
        std::mem::swap(&mut self.scroll, &mut snap.scroll);
        std::mem::swap(&mut self.view, &mut snap.view);
        let len = self.buffer.len_chars();
        for s in &mut self.sels {
            s.anchor = s.anchor.min(len);
            s.head = s.head.min(len);
        }
        self.primary = self.primary.min(self.sels.len().saturating_sub(1));
    }

    pub fn primary_sel(&self) -> Selection {
        self.sels[self.primary.min(self.sels.len() - 1)]
    }

    pub fn caret_line_col(&self) -> (usize, usize) {
        let head = self.primary_sel().head;
        let line = self.buffer.rope.char_to_line(head);
        (line, head - self.buffer.rope.line_to_char(line))
    }

    pub fn selected_chars(&self) -> usize {
        self.sels.iter().map(|s| s.end() - s.start()).sum()
    }

    // ---------------------------------------------------------------- selection

    pub fn set_sels(&mut self, mut sels: Vec<Selection>, primary: usize) {
        if sels.is_empty() {
            sels.push(Selection::caret(0));
        }
        let len = self.buffer.len_chars();
        for s in &mut sels {
            s.anchor = s.anchor.min(len);
            s.head = s.head.min(len);
        }
        let primary = primary.min(sels.len() - 1);
        self.primary = normalize(&mut sels, primary);
        self.sels = sels;
        self.buffer.break_coalescing();
        self.unfold_at_carets();
    }

    pub fn set_caret(&mut self, pos: usize) {
        self.set_sels(vec![Selection::caret(pos)], 0);
    }

    pub fn select_all(&mut self) {
        let len = self.buffer.len_chars();
        self.set_sels(vec![Selection::new(0, len)], 0);
    }

    /// Collapse to the primary selection (Escape).
    pub fn collapse(&mut self) -> bool {
        if self.sels.len() > 1 {
            let p = self.primary_sel();
            self.set_sels(vec![p], 0);
            true
        } else if !self.sels[0].is_empty() {
            let h = self.sels[0].head;
            self.set_caret(h);
            true
        } else {
            false
        }
    }

    // ---------------------------------------------------------------- edits

    /// Apply replacements (sorted, non-overlapping) with explicit after-selections.
    pub fn apply(&mut self, edits: Vec<(Range<usize>, String)>, after: Vec<Selection>, kind: EditKind) {
        let before = self.sels.clone();
        self.buffer.transact(edits, &before, &after, kind);
        self.after_edit();
        let primary = self.primary;
        self.set_sels_keep_coalescing(after, primary);
    }

    fn set_sels_keep_coalescing(&mut self, mut sels: Vec<Selection>, primary: usize) {
        if sels.is_empty() {
            sels.push(Selection::caret(0));
        }
        let primary = primary.min(sels.len() - 1);
        self.primary = normalize(&mut sels, primary);
        self.sels = sels;
    }

    /// Feed applied edits to syntax, folds, bookmarks and caches.
    fn after_edit(&mut self) {
        let edits = self.buffer.take_pending();
        if let Some(syntax) = self.syntax.as_mut() {
            for e in &edits {
                syntax.edit(e);
            }
        }
        for e in &edits {
            let (start, removed, added) = (e.start_line(), e.removed_lines(), e.added_lines());
            if removed == 0 && added == 0 {
                continue;
            }
            let shift = |line: usize| -> Option<usize> {
                if line <= start {
                    Some(line)
                } else if line <= start + removed {
                    None
                } else {
                    Some(line + added - removed)
                }
            };
            self.bookmarks = self.bookmarks.iter().filter_map(|l| shift(*l)).collect();
            self.bookmarks.dedup();
            // A line-count change inside a fold body (or removing its header)
            // unfolds it; folds below just shift.
            let edit_end = start + removed;
            self.folds = self
                .folds
                .iter()
                .filter(|(h, end)| !(start <= *end && edit_end > *h) && !(start > *h && start <= *end))
                .filter_map(|(h, end)| Some((shift(*h)?, shift(*end)?)))
                .filter(|(h, end)| end > h)
                .collect();
        }
        for e in &edits {
            let line_len = self.buffer.line_len(e.new_end_point.0.min(self.buffer.len_lines() - 1));
            self.max_line_chars = self.max_line_chars.max(line_len);
        }
        if !edits.is_empty() {
            self.view.invalidate_text();
        }
    }

    pub fn undo(&mut self) {
        if let Some(sels) = self.buffer.undo() {
            self.after_edit();
            self.set_sels(sels, usize::MAX);
        }
    }

    pub fn redo(&mut self) {
        if let Some(sels) = self.buffer.redo() {
            self.after_edit();
            self.set_sels(sels, usize::MAX);
        }
    }

    pub fn indent_unit(&self) -> String {
        if self.hard_tabs {
            "\t".into()
        } else {
            " ".repeat(self.tab_size)
        }
    }

    fn leading_ws(&self, line: usize) -> String {
        self.buffer
            .rope
            .line(line)
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect()
    }

    /// Replace each selection with `text_for(selection)`.
    pub fn replace_each(&mut self, kind: EditKind, text_for: impl Fn(&Selection) -> String) {
        let edits: Vec<(Range<usize>, String)> = self.sels.iter().map(|s| (s.range(), text_for(s))).collect();
        let after = carets_after(&edits);
        self.apply(edits, after, kind);
    }

    pub fn insert_text(&mut self, text: &str) {
        if text == "\n" {
            return self.newline();
        }
        // Typing a closing bracket right before the same bracket skips it.
        if text.chars().count() == 1 && self.sels.iter().all(|s| s.is_empty()) {
            let c = text.chars().next().unwrap();
            if matches!(c, ')' | ']' | '}') && self.sels.iter().all(|s| self.buffer.char_at(s.head) == Some(c)) {
                let sels = self.sels.iter().map(|s| Selection::caret(s.head + 1)).collect();
                let p = self.primary;
                self.set_sels(sels, p);
                return;
            }
        }
        let kind = if text.chars().all(|c| !c.is_whitespace()) { EditKind::Typing } else { EditKind::Other };
        self.replace_each(kind, |_| text.to_string());
    }

    /// Insert one string per selection (multi-cursor paste).
    pub fn insert_per_selection(&mut self, texts: &[String]) {
        let edits: Vec<(Range<usize>, String)> =
            self.sels.iter().zip(texts).map(|(s, t)| (s.range(), t.clone())).collect();
        let after = carets_after(&edits);
        self.apply(edits, after, EditKind::Other);
    }

    pub fn newline(&mut self) {
        let unit = self.indent_unit();
        let python = self.lang.id == "python";
        let mut edits = Vec::new();
        let mut after = Vec::new();
        let mut delta: isize = 0;
        for s in &self.sels {
            let line = self.buffer.rope.char_to_line(s.start());
            let line_start = self.buffer.rope.line_to_char(line);
            let mut indent = self.leading_ws(line);
            let col = s.start() - line_start;
            if indent.chars().count() > col {
                indent = indent.chars().take(col).collect();
            }
            let before = if s.start() > 0 { self.buffer.char_at(s.start() - 1) } else { None };
            let after_c = self.buffer.char_at(s.end());
            let opens = matches!(before, Some('{') | Some('(') | Some('[')) || (python && before == Some(':'));
            let closes = matches!((before, after_c), (Some('{'), Some('}')) | (Some('('), Some(')')) | (Some('['), Some(']')));
            let (text, caret_off) = if closes {
                let inner = format!("\n{indent}{unit}");
                let t = format!("{inner}\n{indent}");
                (t, inner.chars().count())
            } else if opens {
                let t = format!("\n{indent}{unit}");
                let n = t.chars().count();
                (t, n)
            } else {
                let t = format!("\n{indent}");
                let n = t.chars().count();
                (t, n)
            };
            let start = (s.start() as isize + delta) as usize;
            delta += text.chars().count() as isize - (s.end() - s.start()) as isize;
            after.push(Selection::caret(start + caret_off));
            edits.push((s.range(), text));
        }
        self.apply(edits, after, EditKind::Other);
    }

    fn soft_tab_backspace_len(&self, pos: usize) -> usize {
        let line = self.buffer.rope.char_to_line(pos);
        let line_start = self.buffer.rope.line_to_char(line);
        let col = pos - line_start;
        if self.hard_tabs || col == 0 {
            return 1;
        }
        let prefix = self.buffer.slice_string(line_start..pos);
        if !prefix.chars().all(|c| c == ' ') {
            return 1;
        }
        let rem = col % self.tab_size;
        if rem == 0 { self.tab_size } else { rem }
    }

    pub fn backspace(&mut self, word: bool) {
        let mut ranges: Vec<Range<usize>> = self
            .sels
            .iter()
            .map(|s| {
                if !s.is_empty() {
                    s.range()
                } else if s.head == 0 {
                    0..0
                } else if word {
                    self.word_left(s.head)..s.head
                } else {
                    // Delete a whole bracket pair when the caret sits between it.
                    let prev = self.buffer.char_at(s.head - 1);
                    let next = self.buffer.char_at(s.head);
                    if matches!((prev, next), (Some('('), Some(')')) | (Some('['), Some(']')) | (Some('{'), Some('}')) | (Some('"'), Some('"'))) {
                        s.head - 1..s.head + 1
                    } else {
                        s.head - self.soft_tab_backspace_len(s.head)..s.head
                    }
                }
            })
            .collect();
        merge_ranges(&mut ranges);
        let edits: Vec<(Range<usize>, String)> = ranges.into_iter().map(|r| (r, String::new())).collect();
        let after = carets_after(&edits);
        self.apply(edits, after, EditKind::Delete);
    }

    pub fn delete_forward(&mut self, word: bool) {
        let len = self.buffer.len_chars();
        let mut ranges: Vec<Range<usize>> = self
            .sels
            .iter()
            .map(|s| {
                if !s.is_empty() {
                    s.range()
                } else if word {
                    s.head..self.word_right(s.head)
                } else {
                    s.head..(s.head + 1).min(len)
                }
            })
            .collect();
        merge_ranges(&mut ranges);
        let edits: Vec<(Range<usize>, String)> = ranges.into_iter().map(|r| (r, String::new())).collect();
        let after = carets_after(&edits);
        self.apply(edits, after, EditKind::Delete);
    }

    /// Lines touched by each selection, merged into disjoint blocks.
    fn line_blocks(&self) -> Vec<(usize, usize)> {
        let rope = &self.buffer.rope;
        let mut blocks: Vec<(usize, usize)> = self
            .sels
            .iter()
            .map(|s| {
                let first = rope.char_to_line(s.start());
                let mut last = rope.char_to_line(s.end());
                if last > first && s.end() == rope.line_to_char(last) {
                    last -= 1;
                }
                (first, last)
            })
            .collect();
        blocks.sort();
        let mut out: Vec<(usize, usize)> = Vec::new();
        for b in blocks {
            match out.last_mut() {
                Some(last) if b.0 <= last.1 + 1 && b.0 <= last.1 => last.1 = last.1.max(b.1),
                _ => out.push(b),
            }
        }
        out
    }

    fn map_sels(&self, edits: &[(Range<usize>, String)]) -> Vec<Selection> {
        self.sels
            .iter()
            .map(|s| Selection::new(map_pos(s.anchor, edits), map_pos(s.head, edits)))
            .collect()
    }

    pub fn tab(&mut self) {
        let multi_line = self.sels.iter().any(|s| {
            let r = &self.buffer.rope;
            r.char_to_line(s.start()) != r.char_to_line(s.end())
        });
        if multi_line {
            return self.indent_lines();
        }
        let tab_size = self.tab_size;
        let hard = self.hard_tabs;
        let rope = self.buffer.rope.clone();
        self.replace_each(EditKind::Other, |s| {
            if hard {
                "\t".into()
            } else {
                let line = rope.char_to_line(s.start());
                let col = s.start() - rope.line_to_char(line);
                " ".repeat(tab_size - col % tab_size)
            }
        });
    }

    pub fn indent_lines(&mut self) {
        let unit = self.indent_unit();
        let mut edits = Vec::new();
        for (first, last) in self.line_blocks() {
            for line in first..=last {
                if self.buffer.line_len(line) > 0 {
                    let at = self.buffer.rope.line_to_char(line);
                    edits.push((at..at, unit.clone()));
                }
            }
        }
        let after = self.map_sels(&edits);
        self.apply(edits, after, EditKind::Other);
    }

    pub fn outdent_lines(&mut self) {
        let mut edits = Vec::new();
        for (first, last) in self.line_blocks() {
            for line in first..=last {
                let at = self.buffer.rope.line_to_char(line);
                let ws = self.leading_ws(line);
                let n = if ws.starts_with('\t') {
                    1
                } else {
                    ws.chars().take(self.tab_size).take_while(|c| *c == ' ').count()
                };
                if n > 0 {
                    edits.push((at..at + n, String::new()));
                }
            }
        }
        let after = self.map_sels(&edits);
        self.apply(edits, after, EditKind::Other);
    }

    pub fn toggle_comment(&mut self) {
        let Some(token) = self.lang.comment else { return };
        let blocks = self.line_blocks();
        let lines: Vec<usize> = blocks.iter().flat_map(|(a, b)| *a..=*b).collect();
        let non_blank: Vec<usize> =
            lines.iter().copied().filter(|l| !self.buffer.line_text(*l).trim().is_empty()).collect();
        if non_blank.is_empty() {
            return;
        }
        let all_commented = non_blank.iter().all(|l| self.buffer.line_text(*l).trim_start().starts_with(token));
        let mut edits = Vec::new();
        if all_commented {
            for l in &non_blank {
                let text = self.buffer.line_text(*l);
                let ws = text.chars().take_while(|c| c.is_whitespace()).count();
                let rest: String = text.chars().skip(ws + token.chars().count()).collect();
                let n = token.chars().count() + usize::from(rest.starts_with(' '));
                let at = self.buffer.rope.line_to_char(*l) + ws;
                edits.push((at..at + n, String::new()));
            }
        } else {
            let min_ws = non_blank
                .iter()
                .map(|l| self.buffer.line_text(*l).chars().take_while(|c| c.is_whitespace()).count())
                .min()
                .unwrap_or(0);
            for l in &non_blank {
                let at = self.buffer.rope.line_to_char(*l) + min_ws;
                edits.push((at..at, format!("{token} ")));
            }
        }
        let after = self.map_sels(&edits);
        self.apply(edits, after, EditKind::Other);
    }

    /// Char range of whole lines first..=last, including the final newline
    /// when there is one.
    fn lines_range(&self, first: usize, last: usize) -> Range<usize> {
        let rope = &self.buffer.rope;
        let start = rope.line_to_char(first);
        let end = if last + 1 < rope.len_lines() { rope.line_to_char(last + 1) } else { rope.len_chars() };
        start..end
    }

    pub fn delete_lines(&mut self) {
        let mut edits = Vec::new();
        for (first, last) in self.line_blocks() {
            let mut r = self.lines_range(first, last);
            // Deleting the last line also removes the newline before it.
            if last + 1 >= self.buffer.len_lines() && first > 0 {
                r.start -= 1;
            }
            edits.push((r, String::new()));
        }
        let after = carets_after(&edits);
        self.apply(edits, after, EditKind::Other);
    }

    pub fn duplicate_lines(&mut self) {
        let mut edits = Vec::new();
        for (first, last) in self.line_blocks() {
            let end = self.buffer.line_range(last).end;
            let text = self.buffer.slice_string(self.buffer.rope.line_to_char(first)..end);
            edits.push((end..end, format!("\n{text}")));
        }
        // Carets move down onto the copy.
        let mut delta = 0usize;
        let mut after = self.sels.clone();
        let blocks = self.line_blocks();
        for (i, (first, last)) in blocks.iter().enumerate() {
            let len = edits[i].1.chars().count();
            for s in after.iter_mut() {
                let line = self.buffer.rope.char_to_line(s.head);
                if line >= *first && line <= *last {
                    s.anchor += len + delta;
                    s.head += len + delta;
                }
            }
            delta += len;
            let _ = last;
        }
        let after = after.into_iter().map(|s| Selection::new(s.anchor, s.head)).collect();
        self.apply(edits, after, EditKind::Other);
    }

    pub fn move_lines(&mut self, up: bool) {
        let blocks = self.line_blocks();
        let total = self.buffer.len_lines();
        if (up && blocks.first().map(|b| b.0 == 0).unwrap_or(true))
            || (!up && blocks.last().map(|b| b.1 + 1 >= total).unwrap_or(true))
        {
            return;
        }
        let mut edits = Vec::new();
        let mut shifts: Vec<(usize, usize, isize)> = Vec::new();
        for (first, last) in blocks {
            let block = self.buffer.slice_string(self.buffer.rope.line_to_char(first)..self.buffer.line_range(last).end);
            if up {
                let above = self.buffer.line_text(first - 1);
                let start = self.buffer.rope.line_to_char(first - 1);
                let end = self.buffer.line_range(last).end;
                edits.push((start..end, format!("{block}\n{above}")));
                shifts.push((first, last, -(above.chars().count() as isize + 1)));
            } else {
                let below = self.buffer.line_text(last + 1);
                let start = self.buffer.rope.line_to_char(first);
                let end = self.buffer.line_range(last + 1).end;
                edits.push((start..end, format!("{below}\n{block}")));
                shifts.push((first, last, below.chars().count() as isize + 1));
            }
        }
        let rope = &self.buffer.rope;
        let after = self
            .sels
            .iter()
            .map(|s| {
                let line = rope.char_to_line(s.head);
                let d = shifts.iter().find(|(f, l, _)| line >= *f && line <= *l).map(|x| x.2).unwrap_or(0);
                Selection::new((s.anchor as isize + d) as usize, (s.head as isize + d) as usize)
            })
            .collect();
        self.apply(edits, after, EditKind::Other);
        // Keep bookmarks/folds simple: moved lines drop their fold state.
    }

    pub fn select_lines(&mut self) {
        let rope = &self.buffer.rope;
        let sels = self
            .sels
            .iter()
            .map(|s| {
                let first = rope.char_to_line(s.start());
                let mut last = rope.char_to_line(s.end());
                if !s.is_empty() && s.end() == rope.line_to_char(last) && last > first {
                    last -= 1;
                }
                // Already a full-line selection: extend by one more line.
                let cur = self.lines_range(first, last);
                if s.start() == cur.start && s.end() == cur.end && last + 1 < rope.len_lines() {
                    last += 1;
                }
                let r = self.lines_range(first, last);
                Selection::new(r.start, r.end)
            })
            .collect();
        let p = self.primary;
        self.set_sels(sels, p);
    }

    pub fn convert_case(&mut self, upper: bool) {
        let rope = self.buffer.rope.clone();
        let sels = self.sels.clone();
        let edits: Vec<(Range<usize>, String)> = sels
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| {
                let t = rope.slice(s.range()).to_string();
                (s.range(), if upper { t.to_uppercase() } else { t.to_lowercase() })
            })
            .collect();
        if edits.is_empty() {
            return;
        }
        let after = sels.iter().map(|s| Selection::new(map_pos(s.anchor, &edits), map_pos(s.head, &edits))).collect();
        self.apply(edits, after, EditKind::Other);
    }

    /// Replace each selection with `f(text)`, selecting the result. Empty
    /// selections take the word under the caret when `word` is set.
    /// Returns false (and changes nothing) if `f` refused any selection.
    pub fn transform_selections(&mut self, word: bool, f: impl Fn(&str) -> Option<String>) -> bool {
        let rope = self.buffer.rope.clone();
        let mut ranges: Vec<(usize, Range<usize>)> = Vec::new();
        for (i, s) in self.sels.iter().enumerate() {
            let r = if s.is_empty() && word { self.word_at(s.head) } else { s.range() };
            if r.start < r.end {
                ranges.push((i, r));
            }
        }
        if ranges.is_empty() {
            return true;
        }
        let mut edits: Vec<(Range<usize>, String)> = Vec::with_capacity(ranges.len());
        for (_, r) in &ranges {
            match f(&rope.slice(r.clone()).to_string()) {
                Some(t) => edits.push((r.clone(), t)),
                None => return false,
            }
        }
        // New selections cover the replaced text (positions shift by the
        // length changes of the edits before them).
        let mut delta: isize = 0;
        let mut after = self.sels.clone();
        for ((i, r), (_, t)) in ranges.iter().zip(&edits) {
            let start = (r.start as isize + delta) as usize;
            let len = t.chars().count();
            let back = self.sels[*i].head < self.sels[*i].anchor;
            after[*i] = if back { Selection::new(start + len, start) } else { Selection::new(start, start + len) };
            delta += len as isize - (r.end - r.start) as isize;
        }
        // Carets with no edit keep their place, shifted.
        for (i, s) in self.sels.iter().enumerate() {
            if !ranges.iter().any(|(k, _)| *k == i) {
                after[i] = Selection::new(map_pos(s.anchor, &edits), map_pos(s.head, &edits));
            }
        }
        self.apply(edits, after, EditKind::Other);
        true
    }

    pub fn trim_trailing_whitespace(&mut self) {
        let mut edits = Vec::new();
        for line in 0..self.buffer.len_lines() {
            let r = self.buffer.line_range(line);
            let text = self.buffer.slice_string(r.clone());
            let trimmed = text.trim_end_matches([' ', '\t']).chars().count();
            if trimmed < r.end - r.start {
                edits.push((r.start + trimmed..r.end, String::new()));
            }
        }
        let after = self.map_sels(&edits);
        self.apply(edits, after, EditKind::Other);
    }

    // ---------------------------------------------------------------- words

    pub fn word_left(&self, pos: usize) -> usize {
        let rope = &self.buffer.rope;
        let mut p = pos;
        while p > 0 && char_class(rope.char(p - 1)) == CharClass::Space {
            p -= 1;
        }
        if p == 0 {
            return 0;
        }
        let class = char_class(rope.char(p - 1));
        if class == CharClass::Newline {
            return p - 1;
        }
        while p > 0 && char_class(rope.char(p - 1)) == class {
            p -= 1;
        }
        p
    }

    pub fn word_right(&self, pos: usize) -> usize {
        let rope = &self.buffer.rope;
        let len = rope.len_chars();
        let mut p = pos;
        if p < len && char_class(rope.char(p)) == CharClass::Newline {
            return p + 1;
        }
        while p < len && char_class(rope.char(p)) == CharClass::Space {
            p += 1;
        }
        if p >= len {
            return len;
        }
        let class = char_class(rope.char(p));
        if class == CharClass::Newline {
            return p;
        }
        while p < len && char_class(rope.char(p)) == class {
            p += 1;
        }
        p
    }

    /// Grow each selection to the next enclosing syntax node: word ->
    /// expression -> bracket contents -> brackets -> statement -> block...
    /// Without a grammar: word -> line -> everything.
    pub fn expand_selection(&mut self) {
        let cur: Vec<(usize, usize)> = self.sels.iter().map(|s| (s.start(), s.end())).collect();
        if cur != self.expand_last {
            self.expand_stack.clear();
        }
        let before = self.sels.clone();
        let rope = self.buffer.rope.clone();
        let len = rope.len_chars();
        let tree = self.syntax().and_then(|s| s.tree(&rope).cloned());
        let mut out = Vec::with_capacity(before.len());
        for s in &before {
            let (a, b) = (s.start(), s.end());
            let grown = match &tree {
                Some(tree) => grow_by_syntax(&rope, tree, a, b),
                None => None,
            }
            .or_else(|| {
                // Plain text: word, then the line, then all.
                let w = self.word_at(a);
                if a == b && w.start < w.end {
                    return Some((w.start, w.end));
                }
                let first = rope.char_to_line(a);
                let last = rope.char_to_line(b.max(a + 1).min(len.max(1)) - 1).max(first);
                let lr = self.lines_range(first, last);
                let line_end = if lr.end > lr.start && rope.char(lr.end - 1) == '\n' { lr.end - 1 } else { lr.end };
                if (lr.start, line_end) != (a, b) && lr.start <= a && line_end >= b {
                    return Some((lr.start, line_end));
                }
                Some((0, len))
            })
            .unwrap_or((a, b));
            out.push(if s.head < s.anchor { Selection::new(grown.1, grown.0) } else { Selection::new(grown.0, grown.1) });
        }
        if out.iter().zip(&before).all(|(n, o)| n.start() == o.start() && n.end() == o.end()) {
            return;
        }
        self.expand_stack.push(before);
        let p = self.primary;
        self.set_sels(out, p);
        self.expand_last = self.sels.iter().map(|s| (s.start(), s.end())).collect();
    }

    /// Step back to what Expand Selection grew from.
    pub fn shrink_selection(&mut self) {
        let cur: Vec<(usize, usize)> = self.sels.iter().map(|s| (s.start(), s.end())).collect();
        if cur != self.expand_last {
            self.expand_stack.clear();
            return;
        }
        if let Some(prev) = self.expand_stack.pop() {
            let p = self.primary;
            self.set_sels(prev, p);
            self.expand_last = if self.expand_stack.is_empty() { Vec::new() } else { self.sels.iter().map(|s| (s.start(), s.end())).collect() };
        }
    }

    pub fn word_at(&self, pos: usize) -> Range<usize> {
        let rope = &self.buffer.rope;
        let len = rope.len_chars();
        let class_at = |p: usize| if p < len { Some(char_class(rope.char(p))) } else { None };
        let class = match (class_at(pos), pos.checked_sub(1).and_then(class_at)) {
            (Some(CharClass::Word), _) => CharClass::Word,
            (_, Some(CharClass::Word)) => CharClass::Word,
            (Some(c), _) if c != CharClass::Newline => c,
            _ => return pos..pos,
        };
        let mut start = pos;
        while start > 0 && char_class(rope.char(start - 1)) == class {
            start -= 1;
        }
        let mut end = pos;
        while end < len && char_class(rope.char(end)) == class {
            end += 1;
        }
        start..end
    }

    /// Ctrl+D: select the word under the caret, then add the next occurrence.
    pub fn select_next_occurrence(&mut self) {
        let p = self.primary_sel();
        if p.is_empty() {
            let w = self.word_at(p.head);
            if !w.is_empty() {
                let mut sels = self.sels.clone();
                sels[self.primary] = Selection::new(w.start, w.end);
                let primary = self.primary;
                self.set_sels(sels, primary);
            }
            return;
        }
        let needle = self.buffer.slice_string(p.range());
        let hay = self.buffer.rope.to_string();
        let last_end = self.sels.iter().map(|s| s.end()).max().unwrap_or(0);
        let start_byte = self.buffer.rope.char_to_byte(last_end);
        let found = hay[start_byte..]
            .find(&needle)
            .map(|b| b + start_byte)
            .or_else(|| hay.find(&needle))
            .map(|b| self.buffer.rope.byte_to_char(b));
        if let Some(start) = found {
            let end = start + needle.chars().count();
            if self.sels.iter().any(|s| s.start() == start) {
                return;
            }
            let mut sels = self.sels.clone();
            sels.push(Selection::new(start, end));
            let idx = sels.len() - 1;
            self.set_sels(sels, idx);
            // set_sels re-sorts; make the new one primary.
            if let Some(i) = self.sels.iter().position(|s| s.start() == start) {
                self.primary = i;
            }
        }
    }

    /// Select every occurrence of the primary selection (or word).
    pub fn select_all_occurrences(&mut self) {
        let mut p = self.primary_sel();
        if p.is_empty() {
            let w = self.word_at(p.head);
            if w.is_empty() {
                return;
            }
            p = Selection::new(w.start, w.end);
        }
        let needle = self.buffer.slice_string(p.range());
        let hay = self.buffer.rope.to_string();
        let n = needle.chars().count();
        let mut sels = Vec::new();
        let (mut last_b, mut last_c) = (0usize, 0usize);
        for (b, _) in hay.match_indices(&needle) {
            let c = last_c + hay[last_b..b].chars().count();
            last_b = b;
            last_c = c;
            sels.push(Selection::new(c, c + n));
            if sels.len() >= search::MATCH_LIMIT {
                break;
            }
        }
        let primary = sels.iter().position(|s| s.start() == p.start()).unwrap_or(0);
        self.set_sels(sels, primary);
    }

    // ---------------------------------------------------------------- folds

    fn indent_width(&self, line: usize) -> Option<usize> {
        let mut width = 0;
        for c in self.buffer.rope.line(line).chars() {
            match c {
                ' ' => width += 1,
                '\t' => width += self.tab_size - width % self.tab_size,
                '\n' | '\r' => return None,
                _ => return Some(width),
            }
        }
        None
    }

    /// Indent-based fold range starting at `line` (Zed-style).
    pub fn fold_range(&self, line: usize) -> Option<(usize, usize)> {
        let base = self.indent_width(line)?;
        let total = self.buffer.len_lines();
        let mut last_inner = None;
        let mut l = line + 1;
        while l < total {
            match self.indent_width(l) {
                None => {}
                Some(w) if w > base => last_inner = Some(l),
                Some(_) => break,
            }
            l += 1;
        }
        last_inner.map(|end| (line, end))
    }

    /// Cheap check for the gutter chevron: next non-blank line is deeper.
    pub fn is_foldable(&self, line: usize) -> bool {
        let Some(base) = self.indent_width(line) else { return false };
        let total = self.buffer.len_lines();
        (line + 1..total.min(line + 50)).find_map(|l| self.indent_width(l)).map(|w| w > base).unwrap_or(false)
    }

    pub fn fold_at_line(&self, line: usize) -> Option<usize> {
        self.folds.iter().position(|(h, _)| *h == line)
    }

    pub fn is_hidden(&self, line: usize) -> bool {
        self.folds.iter().any(|(h, e)| line > *h && line <= *e)
    }

    pub fn toggle_fold(&mut self, line: usize) {
        if let Some(i) = self.fold_at_line(line) {
            self.folds.remove(i);
        } else if let Some(range) = self.fold_range(line) {
            self.folds.retain(|(h, e)| !(*h >= range.0 && *e <= range.1));
            if self.folds.iter().any(|(h, e)| range.0 > *h && range.0 <= *e) {
                return;
            }
            self.folds.push(range);
            self.folds.sort();
            // Carets inside the fold move to its header.
            let header_end = self.buffer.line_range(line).end;
            let rope = self.buffer.rope.clone();
            let sels: Vec<Selection> = self
                .sels
                .iter()
                .map(|s| {
                    let l = rope.char_to_line(s.head);
                    if l > range.0 && l <= range.1 { Selection::caret(header_end) } else { *s }
                })
                .collect();
            let mut sels = sels;
            self.primary = normalize(&mut sels, self.primary);
            self.sels = sels;
        }
        self.view.invalidate();
    }

    pub fn fold_caret(&mut self, fold: bool) {
        let line = self.caret_line_col().0;
        // Fold the innermost foldable block containing the caret.
        let mut target = None;
        let mut l = line as isize;
        let base = self.indent_width(line);
        while l >= 0 {
            let lu = l as usize;
            if fold {
                if let Some(r) = self.fold_range(lu) {
                    if r.1 >= line && (lu == line || base.map(|b| self.indent_width(lu).map(|w| w < b).unwrap_or(false)).unwrap_or(true)) && self.fold_at_line(lu).is_none() {
                        target = Some(lu);
                        break;
                    }
                }
            } else if self.fold_at_line(lu).is_some() {
                target = Some(lu);
                break;
            }
            if lu == line && !fold {
                // Only unfold a fold on the caret line.
                break;
            }
            l -= 1;
        }
        if let Some(t) = target {
            self.toggle_fold(t);
        }
    }

    pub fn fold_all(&mut self) {
        self.folds.clear();
        let total = self.buffer.len_lines();
        let mut line = 0;
        while line < total {
            if self.indent_width(line) == Some(0) {
                if let Some(r) = self.fold_range(line) {
                    self.folds.push(r);
                    line = r.1 + 1;
                    continue;
                }
            }
            line += 1;
        }
        self.unfold_at_carets_keep();
        self.view.invalidate();
    }

    pub fn unfold_all(&mut self) {
        self.folds.clear();
        self.view.invalidate();
    }

    fn unfold_at_carets(&mut self) {
        if self.folds.is_empty() {
            return;
        }
        let rope = &self.buffer.rope;
        let lines: Vec<usize> = self.sels.iter().map(|s| rope.char_to_line(s.head)).collect();
        let before = self.folds.len();
        self.folds.retain(|(h, e)| !lines.iter().any(|l| *l > *h && *l <= *e));
        if self.folds.len() != before {
            self.view.invalidate();
        }
    }

    fn unfold_at_carets_keep(&mut self) {
        // Fold-all moves carets out of hidden regions instead of unfolding.
        let rope = self.buffer.rope.clone();
        let folds = self.folds.clone();
        for s in &mut self.sels {
            let l = rope.char_to_line(s.head);
            if let Some((h, _)) = folds.iter().find(|(h, e)| l > *h && l <= *e) {
                *s = Selection::caret(rope.line_to_char(*h));
            }
        }
    }

    /// Next visible line after `line`, skipping folded bodies.
    pub fn next_visible(&self, line: usize) -> Option<usize> {
        let mut next = line + 1;
        if let Some((_, end)) = self.folds.iter().find(|(h, _)| *h == line) {
            next = end + 1;
        }
        (next < self.buffer.len_lines()).then_some(next)
    }

    pub fn prev_visible(&self, line: usize) -> Option<usize> {
        if line == 0 {
            return None;
        }
        let prev = line - 1;
        Some(self.folds.iter().find(|(h, e)| prev > *h && prev <= *e).map(|(h, _)| *h).unwrap_or(prev))
    }

    pub fn visible_line_count(&self) -> usize {
        self.buffer.len_lines() - self.folds.iter().map(|(h, e)| e - h).sum::<usize>()
    }

    pub fn display_index(&self, line: usize) -> usize {
        // Hidden lines strictly before `line`.
        let hidden: usize = self.folds.iter().filter(|(h, _)| *h < line).map(|(h, e)| (*e).min(line - 1) - h).sum();
        line - hidden
    }

    pub fn line_for_display_index(&self, idx: usize) -> usize {
        let mut line = idx;
        for (h, e) in &self.folds {
            if *h < line {
                line += e - h;
            } else {
                break;
            }
        }
        line.min(self.buffer.len_lines().saturating_sub(1))
    }

    // ---------------------------------------------------------------- bookmarks

    pub fn toggle_bookmark(&mut self, line: usize) {
        match self.bookmarks.binary_search(&line) {
            Ok(i) => {
                self.bookmarks.remove(i);
            }
            Err(i) => self.bookmarks.insert(i, line),
        }
    }

    pub fn bookmark_target(&self, forward: bool) -> Option<usize> {
        let line = self.caret_line_col().0;
        if forward {
            self.bookmarks.iter().copied().find(|l| *l > line).or(self.bookmarks.first().copied())
        } else {
            self.bookmarks.iter().rev().copied().find(|l| *l < line).or(self.bookmarks.last().copied())
        }
    }

    // ---------------------------------------------------------------- search

    /// Recompute matches if the query or buffer changed.
    pub fn update_search(&mut self, pattern: &str, opts: &search::SearchOptions) {
        let key = (pattern.to_string(), opts.clone(), self.buffer.version());
        if self.search.key.as_ref() == Some(&key) {
            return;
        }
        self.search.key = Some(key);
        self.search.matches.clear();
        self.search.capped = false;
        self.search.error = None;
        if pattern.is_empty() {
            return;
        }
        match search::compile(pattern, opts) {
            Ok(re) => {
                let hay = self.buffer.rope.to_string();
                let (m, capped) = search::find_all(&hay, &re);
                self.search.matches = m;
                self.search.capped = capped;
            }
            Err(e) => self.search.error = Some(e),
        }
    }

    pub fn clear_search(&mut self) {
        self.search = SearchState::default();
    }

    /// Index of the match at the primary selection, if it is one.
    pub fn current_match(&self) -> Option<usize> {
        let p = self.primary_sel();
        self.search.matches.binary_search_by(|m| m.start.cmp(&p.start())).ok().filter(|i| self.search.matches[*i].end == p.end())
    }

    pub fn select_match(&mut self, forward: bool) -> bool {
        if self.search.matches.is_empty() {
            return false;
        }
        let p = self.primary_sel();
        let ms = &self.search.matches;
        let i = if forward {
            ms.iter().position(|m| m.start >= p.end() && !(m.start == p.start() && m.end == p.end())).unwrap_or(0)
        } else {
            ms.iter().rposition(|m| m.end <= p.start() && m.start < p.start()).unwrap_or(ms.len() - 1)
        };
        let m = ms[i].clone();
        self.set_sels(vec![Selection::new(m.start, m.end)], 0);
        true
    }

    /// Select the first match at or after the caret (incremental find).
    pub fn select_match_from(&mut self, pos: usize) -> bool {
        let Some(m) = self.search.matches.iter().find(|m| m.start >= pos).or(self.search.matches.first()).cloned() else {
            return false;
        };
        self.set_sels(vec![Selection::new(m.start, m.end)], 0);
        true
    }

    pub fn replace_current(&mut self, pattern: &str, replacement: &str, opts: &search::SearchOptions) -> bool {
        self.update_search(pattern, opts);
        let Some(i) = self.current_match() else {
            return self.select_match(true);
        };
        let Ok(re) = search::compile(pattern, opts) else { return false };
        let m = self.search.matches[i].clone();
        let text = search::replacement_for(&self.buffer.rope, m.clone(), &re, replacement, opts);
        let n = text.chars().count();
        self.apply(vec![(m.clone(), text)], vec![Selection::caret(m.start + n)], EditKind::Other);
        self.update_search(pattern, opts);
        self.select_match(true);
        true
    }

    pub fn replace_all(&mut self, pattern: &str, replacement: &str, opts: &search::SearchOptions) -> usize {
        let Ok(re) = search::compile(pattern, opts) else { return 0 };
        let hay = self.buffer.rope.to_string();
        let (matches, _) = search::find_all(&hay, &re);
        if matches.is_empty() {
            return 0;
        }
        let edits: Vec<(Range<usize>, String)> = matches
            .iter()
            .map(|m| (m.clone(), search::replacement_for(&self.buffer.rope, m.clone(), &re, replacement, opts)))
            .collect();
        let count = edits.len();
        let after = vec![Selection::caret(map_pos(self.primary_sel().head, &edits))];
        self.apply(edits, after, EditKind::Other);
        count
    }
}

fn merge_ranges(ranges: &mut Vec<Range<usize>>) {
    ranges.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in ranges.drain(..) {
        match out.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    *ranges = out;
}

/// Guess indentation from the first ~2000 lines: tabs vs spaces and width.
fn detect_indent(buffer: &Buffer) -> (bool, usize) {
    let (mut tabs, mut spaces) = (0usize, 0usize);
    let mut widths = [0usize; 9];
    let mut prev = 0usize;
    for line in buffer.rope.lines().take(2000) {
        let mut chars = line.chars();
        match chars.next() {
            Some('\t') => tabs += 1,
            Some(' ') => {
                spaces += 1;
                let w = 1 + chars.take_while(|c| *c == ' ').count();
                let d = w.abs_diff(prev);
                if (2..=8).contains(&d) {
                    widths[d] += 1;
                }
                prev = w;
            }
            Some(c) if !c.is_whitespace() => prev = 0,
            _ => {}
        }
    }
    // Default 4; switch only on repeated evidence for 2 or 8.
    let width = if widths[2] >= 2 && widths[2] > widths[4] {
        2
    } else if widths[8] >= 2 && widths[8] > widths[4] && widths[8] > widths[2] {
        8
    } else {
        4
    };
    (tabs > spaces, width)
}

/// The smallest syntax node (or the inside of its brackets) that strictly
/// contains chars `a..b`, as chars.
fn grow_by_syntax(rope: &ropey::Rope, tree: &tree_sitter::Tree, a: usize, b: usize) -> Option<(usize, usize)> {
    let (ba, bb) = (rope.char_to_byte(a), rope.char_to_byte(b));
    let mut node = tree.root_node().descendant_for_byte_range(ba, bb)?;
    loop {
        let (ns, ne) = (node.start_byte(), node.end_byte());
        let contains = ns <= ba && ne >= bb;
        let strictly = contains && (ns < ba || ne > bb);
        if strictly {
            let (cs, ce) = (rope.byte_to_char(ns), rope.byte_to_char(ne));
            // Brackets: their contents (trimmed) come first.
            if ce >= cs + 2 {
                let (open, close) = (rope.char(cs), rope.char(ce - 1));
                if matches!((open, close), ('(', ')') | ('[', ']') | ('{', '}') | ('<', '>')) {
                    let mut is = cs + 1;
                    let mut ie = ce - 1;
                    while is < ie && rope.char(is).is_whitespace() {
                        is += 1;
                    }
                    while ie > is && rope.char(ie - 1).is_whitespace() {
                        ie -= 1;
                    }
                    if is <= a && ie >= b && (is, ie) != (a, b) && ie > is {
                        return Some((is, ie));
                    }
                }
            }
            return Some((cs, ce));
        }
        node = node.parent()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(text: &str) -> Editor {
        Editor::new(text, syntax::plain())
    }

    #[test]
    fn multi_cursor_typing() {
        let mut e = ed("ab\ncd");
        e.set_sels(vec![Selection::caret(1), Selection::caret(4)], 0);
        e.insert_text("X");
        assert_eq!(e.buffer.rope.to_string(), "aXb\ncXd");
        assert_eq!(e.sels.iter().map(|s| s.head).collect::<Vec<_>>(), vec![2, 6]);
        e.undo();
        assert_eq!(e.buffer.rope.to_string(), "ab\ncd");
    }

    #[test]
    fn newline_keeps_indent_and_splits_braces() {
        let mut e = ed("    fn x() {}");
        e.set_caret(12);
        e.newline();
        assert_eq!(e.buffer.rope.to_string(), "    fn x() {\n        \n    }");
        assert_eq!(e.caret_line_col(), (1, 8));
    }

    #[test]
    fn toggle_comment_roundtrip() {
        let mut e = Editor::new("a\n  b", syntax::by_id("rust").unwrap());
        e.select_all();
        e.toggle_comment();
        assert_eq!(e.buffer.rope.to_string(), "// a\n//   b");
        e.toggle_comment();
        assert_eq!(e.buffer.rope.to_string(), "a\n  b");
    }

    #[test]
    fn move_and_duplicate_lines() {
        let mut e = ed("one\ntwo\nthree");
        e.set_caret(5);
        e.move_lines(true);
        assert_eq!(e.buffer.rope.to_string(), "two\none\nthree");
        assert_eq!(e.caret_line_col(), (0, 1));
        e.duplicate_lines();
        assert_eq!(e.buffer.rope.to_string(), "two\ntwo\none\nthree");
        assert_eq!(e.caret_line_col(), (1, 1));
    }

    #[test]
    fn expand_and_shrink_selection() {
        let mut e = Editor::new("fn f() {\n    let x = g(a, b);\n}\n", syntax::by_id("rust").unwrap());
        let text = e.buffer.rope.to_string();
        let at = text.find("a, b").unwrap();
        e.set_caret(at);
        let sel = |e: &Editor| {
            let s = e.primary_sel();
            e.buffer.rope.slice(s.start()..s.end()).to_string()
        };
        e.expand_selection();
        assert_eq!(sel(&e), "a");
        e.expand_selection();
        assert_eq!(sel(&e), "a, b");
        e.expand_selection();
        assert_eq!(sel(&e), "(a, b)");
        e.expand_selection();
        assert_eq!(sel(&e), "g(a, b)");
        e.shrink_selection();
        assert_eq!(sel(&e), "(a, b)");
        e.shrink_selection();
        e.shrink_selection();
        assert_eq!(sel(&e), "a");
        // Plain text: word, line, all.
        let mut p = ed("one two\nthree");
        p.set_caret(5);
        p.expand_selection();
        assert_eq!(sel(&p), "two");
        p.expand_selection();
        assert_eq!(sel(&p), "one two");
        p.expand_selection();
        assert_eq!(sel(&p), "one two\nthree");
    }

    #[test]
    fn select_next_occurrence_adds_cursors() {
        let mut e = ed("foo bar foo");
        e.set_caret(1);
        e.select_next_occurrence();
        assert_eq!(e.sels.len(), 1);
        e.select_next_occurrence();
        assert_eq!(e.sels.len(), 2);
        e.insert_text("x");
        assert_eq!(e.buffer.rope.to_string(), "x bar x");
    }

    #[test]
    fn folds_follow_indentation() {
        let mut e = ed("a\n  b\n  c\nd");
        assert_eq!(e.fold_range(0), Some((0, 2)));
        e.toggle_fold(0);
        assert!(e.is_hidden(1) && e.is_hidden(2) && !e.is_hidden(3));
        assert_eq!(e.next_visible(0), Some(3));
        assert_eq!(e.visible_line_count(), 2);
        assert_eq!(e.line_for_display_index(1), 3);
        assert_eq!(e.display_index(3), 1);
    }

    #[test]
    fn soft_tab_backspace() {
        let mut e = ed("        x");
        e.set_caret(8);
        e.backspace(false);
        assert_eq!(e.buffer.rope.to_string(), "    x");
    }

    #[test]
    fn bookmarks_shift_with_edits() {
        let mut e = ed("a\nb\nc");
        e.toggle_bookmark(2);
        e.set_caret(0);
        e.insert_text("\n");
        assert_eq!(e.bookmarks, vec![3]);
    }
}

#[cfg(test)]
mod paste_tests {
    use super::*;

    #[test]
    fn map_pos_pushes_caret_past_line_insert() {
        let edits = vec![(4..4, "x\n".to_string())];
        assert_eq!(map_pos(4, &edits), 6);
        assert_eq!(map_pos(5, &edits), 7);
        assert_eq!(map_pos(3, &edits), 3);
    }
}
