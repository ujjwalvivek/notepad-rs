//! A document = editor + the file-level truth the editor doesn't own:
//! path, encoding, line ending, on-disk timestamp.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::editor::Editor;
use crate::text::encoding::{self, Encoding, Eol};
use crate::text::buffer::{EditKind, Selection};
use crate::text::syntax;

pub struct Document {
    pub id: u64,
    pub path: Option<PathBuf>,
    pub encoding: Encoding,
    pub eol: Eol,
    pub editor: Editor,
    /// "Untitled-N" number for unsaved docs.
    pub untitled: usize,
    pub disk_mtime: Option<SystemTime>,
    /// Bytes of the file we have read (live tail appends from here).
    pub disk_len: u64,
    /// Live tail: keep appending what's written to the file.
    pub follow: bool,
    /// Line hashes of this file at HEAD (change markers); None = no base.
    pub git_base: Option<std::sync::Arc<Vec<u64>>>,
    /// A base fetch was started (reset to refetch after commits etc).
    pub git_requested: bool,
    /// Buffer version the current markers belong to; a diff is running.
    pub git_marks_version: u64,
    pub git_pending: bool,
    /// Repository root + branch, read from .git (footer chip).
    pub git_branch: Option<(std::path::PathBuf, String)>,
    saved_meta: (Encoding, Eol),
    /// Recovery draft file name (stable per tab).
    pub draft: String,
    pub draft_version: u64,
    /// The welcome / about page (not a file, not saved in the session).
    pub welcome: bool,
    /// Find-in-folder results: per buffer line, the match it points to.
    pub results: Option<Vec<Option<(PathBuf, usize, usize)>>>,
    /// Title override for generated pages ("Search: …").
    pub label: Option<String>,
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl Document {
    pub fn untitled(id: u64, number: usize, wrap: bool) -> Self {
        let mut editor = Editor::new("", syntax::plain());
        editor.wrap = wrap;
        Self {
            id,
            path: None,
            encoding: Encoding::Utf8,
            eol: Eol::platform(),
            editor,
            untitled: number,
            disk_mtime: None,
            disk_len: 0,
            follow: false,
            git_base: None,
            git_requested: false,
            git_marks_version: u64::MAX,
            git_pending: false,
            git_branch: None,
            saved_meta: (Encoding::Utf8, Eol::platform()),
            draft: format!("draft-{}-{id}.txt", std::process::id()),
            draft_version: 0,
            welcome: false,
            results: None,
            label: None,
        }
    }

    pub fn welcome_page(id: u64) -> Self {
        let mut d = Document::untitled(id, 0, false);
        d.welcome = true;
        d
    }

    pub fn open(id: u64, path: &Path, wrap: bool) -> std::io::Result<Self> {
        let bytes = std::fs::read(path)?;
        let disk_len = bytes.len() as u64;
        let (text, encoding, eol) = encoding::decode(bytes);
        let lang = syntax::for_path(Some(path));
        let mut editor = Editor::new(&text, lang);
        // Match the file's own indentation (tabs vs 2 / 4 / 8 spaces).
        if let Some((hard, size)) = crate::text::indent::detect(text.lines()) {
            editor.hard_tabs = hard;
            editor.tab_size = size;
        }
        // Wrapping very large files is slow to lay out; start unwrapped.
        editor.wrap = wrap && text.len() < 4 * 1024 * 1024;
        Ok(Self {
            id,
            path: Some(path.to_path_buf()),
            encoding,
            eol,
            editor,
            untitled: 0,
            disk_mtime: mtime(path),
            disk_len,
            follow: false,
            git_base: None,
            git_requested: false,
            git_marks_version: u64::MAX,
            git_pending: false,
            git_branch: None,
            saved_meta: (encoding, eol),
            draft: format!("draft-{}-{id}.txt", std::process::id()),
            draft_version: 0,
            welcome: false,
            results: None,
            label: None,
        })
    }

    /// Generated pages (welcome, search results) can't be edited or saved.
    pub fn read_only(&self) -> bool {
        self.welcome || self.results.is_some()
    }

    /// The file on disk has the read-only attribute.
    pub fn disk_read_only(&self) -> bool {
        self.path.as_ref().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.permissions().readonly()).unwrap_or(false)
    }

    pub fn title(&self) -> String {
        if self.welcome {
            return "Welcome".into();
        }
        if let Some(l) = &self.label {
            return l.clone();
        }
        match &self.path {
            Some(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()),
            None => format!("Untitled-{}", self.untitled),
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.editor.buffer.is_dirty() || (self.encoding, self.eol) != self.saved_meta
    }

    /// Encode and write atomically (temp + rename), falling back to an
    /// in-place write where the folder isn't writable.
    pub fn save_to(&mut self, path: &Path) -> std::io::Result<()> {
        let text = self.editor.buffer.rope.to_string();
        let bytes = encoding::encode(&text, self.encoding, self.eol);
        write_atomic(path, &bytes)?;
        self.disk_len = bytes.len() as u64;
        let first_save = self.path.as_deref() != Some(path);
        self.path = Some(path.to_path_buf());
        self.editor.buffer.mark_saved();
        self.saved_meta = (self.encoding, self.eol);
        self.disk_mtime = mtime(path);
        if first_save {
            let lang = syntax::for_path(Some(path));
            if lang.id != self.editor.lang.id {
                self.editor.set_language(lang);
            }
        }
        Ok(())
    }

    /// Live tail: append what was written to the file since we last read
    /// it (whole lines only). A shrunk or rewritten file is reloaded.
    /// True when the text changed.
    pub fn follow_tick(&mut self) -> bool {
        use std::io::{Read, Seek, SeekFrom};
        let Some(path) = self.path.clone() else { return false };
        let Ok(meta) = std::fs::metadata(&path) else { return false };
        let len = meta.len();
        if len == self.disk_len || self.is_dirty() {
            return false;
        }
        if len < self.disk_len || !matches!(self.encoding, Encoding::Utf8 | Encoding::Utf8Bom) {
            let ok = self.reload().is_ok();
            let end = self.editor.buffer.len_chars();
            self.editor.set_caret(end);
            return ok;
        }
        let Ok(mut f) = std::fs::File::open(&path) else { return false };
        if f.seek(SeekFrom::Start(self.disk_len)).is_err() {
            return false;
        }
        let mut buf = Vec::with_capacity((len - self.disk_len) as usize);
        if f.take(len - self.disk_len).read_to_end(&mut buf).is_err() {
            return false;
        }
        let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else { return false };
        buf.truncate(last_nl + 1);
        let consumed = buf.len() as u64;
        let text = String::from_utf8_lossy(&buf).replace("\r\n", "\n");
        let end = self.editor.buffer.len_chars();
        let after = vec![Selection::caret(end + text.chars().count())];
        self.editor.apply(vec![(end..end, text)], after, EditKind::Other);
        self.editor.buffer.mark_saved();
        self.disk_len += consumed;
        self.disk_mtime = mtime(&path);
        true
    }

    /// Has the file changed on disk since we loaded/saved it?
    pub fn changed_on_disk(&self) -> bool {
        match (&self.path, self.disk_mtime) {
            (Some(p), Some(t)) => mtime(p).map(|now| now != t).unwrap_or(false),
            _ => false,
        }
    }

    /// Re-read the file, keeping the caret line.
    pub fn reload(&mut self) -> std::io::Result<()> {
        let Some(path) = self.path.clone() else { return Ok(()) };
        let bytes = std::fs::read(&path)?;
        self.disk_len = bytes.len() as u64;
        let (text, encoding, eol) = encoding::decode(bytes);
        let (line, col) = self.editor.caret_line_col();
        let (wrap, scroll) = (self.editor.wrap, self.editor.scroll);
        let (hard, size, revealed) = (self.editor.hard_tabs, self.editor.tab_size, std::mem::take(&mut self.editor.revealed));
        let lang = self.editor.lang;
        self.editor = Editor::new(&text, lang);
        self.editor.wrap = wrap;
        self.editor.hard_tabs = hard;
        self.editor.tab_size = size;
        self.editor.revealed = revealed;
        self.git_marks_version = u64::MAX;
        self.editor.scroll = scroll;
        let line = line.min(self.editor.buffer.len_lines() - 1);
        let pos = self.editor.buffer.rope.line_to_char(line) + col.min(self.editor.buffer.line_len(line));
        self.editor.set_caret(pos);
        self.encoding = encoding;
        self.eol = eol;
        self.saved_meta = (encoding, eol);
        self.disk_mtime = mtime(&path);
        Ok(())
    }

    /// Re-decode the file with an explicit encoding (status bar "Reopen with").
    pub fn reopen_with(&mut self, enc: Encoding) -> std::io::Result<()> {
        let Some(path) = self.path.clone() else { return Ok(()) };
        let bytes = std::fs::read(&path)?;
        let text = match enc {
            Encoding::Windows1252 => encoding_rs::WINDOWS_1252.decode_without_bom_handling(&bytes).0.into_owned(),
            Encoding::Utf16Le => encoding_rs::UTF_16LE.decode_with_bom_removal(&bytes).0.into_owned(),
            Encoding::Utf16Be => encoding_rs::UTF_16BE.decode_with_bom_removal(&bytes).0.into_owned(),
            _ => encoding_rs::UTF_8.decode_with_bom_removal(&bytes).0.into_owned(),
        };
        let eol = encoding::detect_eol(text.as_bytes());
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let lang = self.editor.lang;
        let wrap = self.editor.wrap;
        self.editor = Editor::new(&text, lang);
        self.editor.wrap = wrap;
        self.encoding = enc;
        self.eol = eol;
        self.saved_meta = (enc, eol);
        Ok(())
    }

    /// Replace the buffer with recovered draft text as one undoable edit,
    /// so the tab shows dirty and undo returns to the file on disk.
    pub fn apply_draft(&mut self, draft: &str) {
        let len = self.editor.buffer.len_chars();
        if self.editor.buffer.rope == draft {
            return;
        }
        self.editor.apply(
            vec![(0..len, draft.to_string())],
            vec![crate::text::buffer::Selection::caret(0)],
            crate::text::buffer::EditKind::Other,
        );
        if self.path.is_none() {
            self.editor.buffer.mark_unsaved();
        }
    }

    pub fn set_saved_meta(&mut self, encoding: Encoding, eol: Eol) {
        self.encoding = encoding;
        self.eol = eol;
        self.saved_meta = (encoding, eol);
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.notepad-rs-{}.tmp", std::process::id()));
    match std::fs::write(&tmp, bytes) {
        Ok(()) => match std::fs::rename(&tmp, path) {
            Ok(()) => Ok(()),
            Err(_) => {
                let _ = std::fs::remove_file(&tmp);
                std::fs::write(path, bytes)
            }
        },
        // Folder not writable (or similar): write in place.
        Err(_) => std::fs::write(path, bytes),
    }
}

#[cfg(test)]
mod timing {
    #[test]
    #[ignore]
    fn print_load_timings() {
        let path = std::env::var("NP_BIG").expect("NP_BIG");
        let t = std::time::Instant::now();
        let bytes = std::fs::read(&path).unwrap();
        let read = t.elapsed();
        let t = std::time::Instant::now();
        let (text, _, _) = crate::text::encoding::decode(bytes);
        let decode = t.elapsed();
        let t = std::time::Instant::now();
        let ed = crate::editor::Editor::new(&text, crate::text::syntax::plain());
        let editor = t.elapsed();
        let t = std::time::Instant::now();
        let rope = ropey::Rope::from_str(&text);
        let rope_only = t.elapsed();
        eprintln!("read {read:?} decode {decode:?} editor::new {editor:?} (rope alone {rope_only:?}) lines {}", ed.buffer.len_lines() + rope.len_lines() * 0);
    }
}
