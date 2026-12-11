//! Rope-backed text buffer with transactional undo/redo.
//!
//! Positions are *char* offsets (ropey's native unit). Every change goes
//! through [`Buffer::transact`]: a set of non-overlapping replacements that
//! become one undo step. Applied edits are also logged (with byte offsets
//! and row/column points) so tree-sitter, folds and bookmarks can follow.

use ropey::Rope;
use std::ops::Range;
use std::time::{Duration, Instant};

/// One selection: `anchor` stays put, `head` is where the caret is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
    /// Remembered x (DIPs) for vertical movement through short lines.
    pub goal_x: Option<f32>,
}

impl Selection {
    pub fn caret(pos: usize) -> Self {
        Self { anchor: pos, head: pos, goal_x: None }
    }
    pub fn new(anchor: usize, head: usize) -> Self {
        Self { anchor, head, goal_x: None }
    }
    pub fn start(&self) -> usize {
        self.anchor.min(self.head)
    }
    pub fn end(&self) -> usize {
        self.anchor.max(self.head)
    }
    pub fn range(&self) -> Range<usize> {
        self.start()..self.end()
    }
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

/// Sort selections and merge overlapping ones. Returns the index of the
/// selection that contains the old primary head.
pub fn normalize(sels: &mut Vec<Selection>, primary: usize) -> usize {
    let primary_head = sels.get(primary).map(|s| s.head).unwrap_or(0);
    sels.sort_by_key(|s| (s.start(), s.end()));
    let mut out: Vec<Selection> = Vec::with_capacity(sels.len());
    for sel in sels.drain(..) {
        if let Some(last) = out.last_mut() {
            // Overlapping, or a caret touching another selection's edge.
            let overlaps = sel.start() < last.end()
                || (sel.start() == last.end() && (sel.is_empty() || last.is_empty()));
            if overlaps {
                let start = last.start().min(sel.start());
                let end = last.end().max(sel.end());
                let forward = last.head >= last.anchor;
                *last = if forward { Selection::new(start, end) } else { Selection::new(end, start) };
                continue;
            }
        }
        out.push(sel);
    }
    *sels = out;
    sels.iter()
        .position(|s| s.start() <= primary_head && primary_head <= s.end())
        .unwrap_or(sels.len().saturating_sub(1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditKind {
    Typing,
    Delete,
    Other,
}

#[derive(Debug, Clone)]
struct Change {
    at: usize,
    deleted: String,
    inserted: String,
}

#[derive(Debug, Clone)]
struct Transaction {
    id: u64,
    changes: Vec<Change>,
    before: Vec<Selection>,
    after: Vec<Selection>,
    kind: EditKind,
    time: Instant,
}

/// An applied edit in tree-sitter terms (bytes + row/byte-column points),
/// plus line deltas for folds and bookmarks.
#[derive(Debug, Clone, Copy)]
pub struct AppliedEdit {
    pub start_byte: usize,
    pub old_end_byte: usize,
    pub new_end_byte: usize,
    pub start_point: (usize, usize),
    pub old_end_point: (usize, usize),
    pub new_end_point: (usize, usize),
}

impl AppliedEdit {
    pub fn start_line(&self) -> usize {
        self.start_point.0
    }
    pub fn removed_lines(&self) -> usize {
        self.old_end_point.0 - self.start_point.0
    }
    pub fn added_lines(&self) -> usize {
        self.new_end_point.0 - self.start_point.0
    }
}

pub struct Buffer {
    pub rope: Rope,
    version: u64,
    undo: Vec<Transaction>,
    redo: Vec<Transaction>,
    next_id: u64,
    saved_id: u64,
    /// Applied edits not yet consumed by syntax / folds / bookmarks.
    pending: Vec<AppliedEdit>,
    /// Set when the caret moves by itself: the next typing starts a new
    /// undo step instead of extending the previous one.
    break_coalescing: bool,
}

const COALESCE_WINDOW: Duration = Duration::from_millis(1200);

impl Buffer {
    pub fn new(text: &str) -> Self {
        Self {
            rope: Rope::from_str(text),
            version: 1,
            undo: Vec::new(),
            redo: Vec::new(),
            next_id: 1,
            saved_id: 0,
            pending: Vec::new(),
            break_coalescing: false,
        }
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    fn current_id(&self) -> u64 {
        self.undo.last().map(|t| t.id).unwrap_or(0)
    }

    pub fn is_dirty(&self) -> bool {
        self.current_id() != self.saved_id
    }

    pub fn mark_saved(&mut self) {
        self.saved_id = self.current_id();
    }

    /// Forget the saved state (e.g. a recovered draft of an untitled tab).
    pub fn mark_unsaved(&mut self) {
        self.saved_id = u64::MAX;
    }

    pub fn break_coalescing(&mut self) {
        self.break_coalescing = true;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn take_pending(&mut self) -> Vec<AppliedEdit> {
        std::mem::take(&mut self.pending)
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    /// Char range of a line, excluding its trailing newline.
    pub fn line_range(&self, line: usize) -> Range<usize> {
        let start = self.rope.line_to_char(line);
        let slice = self.rope.line(line);
        let mut len = slice.len_chars();
        if len > 0 && slice.char(len - 1) == '\n' {
            len -= 1;
        }
        start..start + len
    }

    pub fn line_len(&self, line: usize) -> usize {
        let r = self.line_range(line);
        r.end - r.start
    }

    pub fn line_text(&self, line: usize) -> String {
        let r = self.line_range(line);
        self.rope.slice(r).to_string()
    }

    pub fn char_at(&self, pos: usize) -> Option<char> {
        (pos < self.rope.len_chars()).then(|| self.rope.char(pos))
    }

    pub fn slice_string(&self, range: Range<usize>) -> String {
        self.rope.slice(range).to_string()
    }

    /// Apply `edits` (sorted, non-overlapping, in current coordinates) as
    /// one undo step. `before`/`after` are the selections around it.
    pub fn transact(
        &mut self,
        edits: Vec<(Range<usize>, String)>,
        before: &[Selection],
        after: &[Selection],
        kind: EditKind,
    ) {
        if edits.iter().all(|(r, s)| r.is_empty() && s.is_empty()) {
            return;
        }
        let mut changes = Vec::with_capacity(edits.len());
        // Apply back to front so earlier offsets stay valid.
        for (range, text) in edits.into_iter().rev() {
            let deleted = self.apply_change(range.start, range.end - range.start, &text);
            changes.push(Change { at: range.start, deleted, inserted: text });
        }
        self.version += 1;
        self.redo.clear();

        let now = Instant::now();
        // Extend the previous step when the user keeps typing (or deleting)
        // at the same carets; never extend the step that matches the save.
        let coalesce = !self.break_coalescing
            && kind != EditKind::Other
            && match self.undo.last() {
                Some(last) => {
                    last.kind == kind
                        && now.duration_since(last.time) < COALESCE_WINDOW
                        && last.after.len() == before.len()
                        && last.after.iter().zip(before).all(|(a, b)| a.head == b.head && a.anchor == b.anchor)
                        && last.id != self.saved_id
                }
                None => false,
            };
        self.break_coalescing = false;
        if coalesce {
            let last = self.undo.last_mut().unwrap();
            last.changes.extend(changes);
            last.after = after.to_vec();
            last.time = now;
        } else {
            let id = self.next_id;
            self.next_id += 1;
            self.undo.push(Transaction {
                id,
                changes,
                before: before.to_vec(),
                after: after.to_vec(),
                kind,
                time: now,
            });
        }
    }

    /// Undo one step; returns the selections to restore.
    pub fn undo(&mut self) -> Option<Vec<Selection>> {
        let tx = self.undo.pop()?;
        // Changes were applied in order; revert in reverse order.
        for change in tx.changes.iter().rev() {
            self.apply_change(change.at, change.inserted.chars().count(), &change.deleted);
        }
        self.version += 1;
        let sels = tx.before.clone();
        self.redo.push(tx);
        self.break_coalescing = true;
        Some(sels)
    }

    pub fn redo(&mut self) -> Option<Vec<Selection>> {
        let tx = self.redo.pop()?;
        for change in &tx.changes {
            self.apply_change(change.at, change.deleted.chars().count(), &change.inserted);
        }
        self.version += 1;
        let sels = tx.after.clone();
        self.undo.push(tx);
        self.break_coalescing = true;
        Some(sels)
    }

    /// Replace `del_chars` chars at `at` with `insert`; logs the edit and
    /// returns the deleted text.
    fn apply_change(&mut self, at: usize, del_chars: usize, insert: &str) -> String {
        let rope = &mut self.rope;
        let end = at + del_chars;
        let start_byte = rope.char_to_byte(at);
        let old_end_byte = rope.char_to_byte(end);
        let start_row = rope.char_to_line(at);
        let start_col = start_byte - rope.line_to_byte(start_row);
        let old_end_row = rope.char_to_line(end);
        let old_end_col = old_end_byte - rope.line_to_byte(old_end_row);
        let deleted = if del_chars > 0 { rope.slice(at..end).to_string() } else { String::new() };
        if del_chars > 0 {
            rope.remove(at..end);
        }
        if !insert.is_empty() {
            rope.insert(at, insert);
        }
        let newlines = insert.bytes().filter(|b| *b == b'\n').count();
        let new_end_col = match insert.rfind('\n') {
            Some(i) => insert.len() - i - 1,
            None => start_col + insert.len(),
        };
        self.pending.push(AppliedEdit {
            start_byte,
            old_end_byte,
            new_end_byte: start_byte + insert.len(),
            start_point: (start_row, start_col),
            old_end_point: (old_end_row, old_end_col),
            new_end_point: (start_row + newlines, new_end_col),
        });
        deleted
    }
}

/// Map selections through a set of sorted replacements: each edited
/// selection collapses to the end of its replacement text.
pub fn carets_after(edits: &[(Range<usize>, String)]) -> Vec<Selection> {
    let mut delta: isize = 0;
    edits
        .iter()
        .map(|(range, text)| {
            let start = (range.start as isize + delta) as usize;
            let inserted = text.chars().count();
            delta += inserted as isize - (range.end - range.start) as isize;
            Selection::caret(start + inserted)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(b: &Buffer) -> String {
        b.rope.to_string()
    }

    #[test]
    fn multi_edit_undo_redo() {
        let mut b = Buffer::new("abc def");
        let before = [Selection::caret(0)];
        let edits = vec![(0..1, "X".to_string()), (4..7, "YZ".to_string())];
        let after = carets_after(&edits);
        b.transact(edits, &before, &after, EditKind::Other);
        assert_eq!(text(&b), "Xbc YZ");
        assert_eq!(after[0].head, 1);
        assert_eq!(after[1].head, 6);
        assert!(b.is_dirty());
        b.undo();
        assert_eq!(text(&b), "abc def");
        assert!(!b.is_dirty());
        b.redo();
        assert_eq!(text(&b), "Xbc YZ");
    }

    #[test]
    fn typing_coalesces_into_one_undo_step() {
        let mut b = Buffer::new("");
        let mut sels = vec![Selection::caret(0)];
        for c in ["a", "b", "c"] {
            let pos = sels[0].head;
            let edits = vec![(pos..pos, c.to_string())];
            let after = carets_after(&edits);
            b.transact(edits, &sels, &after, EditKind::Typing);
            sels = after;
        }
        assert_eq!(text(&b), "abc");
        b.undo();
        assert_eq!(text(&b), "");
    }

    #[test]
    fn edit_log_reports_points() {
        let mut b = Buffer::new("ab\ncd");
        let edits = vec![(3..3, "x\ny".to_string())];
        b.transact(edits, &[], &[], EditKind::Other);
        let log = b.take_pending();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].start_point, (1, 0));
        assert_eq!(log[0].new_end_point, (2, 1));
        assert_eq!(log[0].added_lines(), 1);
    }

    #[test]
    fn normalize_merges_overlaps() {
        let mut sels = vec![Selection::new(5, 8), Selection::new(0, 6), Selection::caret(10)];
        normalize(&mut sels, 0);
        assert_eq!(sels.len(), 2);
        assert_eq!(sels[0].range(), 0..8);
    }
}
