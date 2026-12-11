//! The application: documents (tabs), chrome, overlays and the command
//! dispatcher. Implements the platform `Handler`.
//!
//! Frame model (a tiny GPUI): every paint lays out the UI and records hit
//! regions (`hits`) in z-order; mouse input resolves against the last
//! frame's regions. State changes just invalidate; WM_PAINT redraws all.

pub mod commands;
pub mod document;
pub mod session;

mod chrome;
mod overlays;

use std::any::Any;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::editor::view::{PaintOpts, Zone};
use crate::gfx::{Gfx, Rect};
use crate::platform::window::{self, Button, Cursor, Event, Handler, Hit, Host, Mods};
use crate::platform::{clipboard, dialogs};
use crate::text::buffer::Selection;
use crate::text::encoding::{Encoding, Eol};
use crate::text::search::SearchOptions;
use crate::text::syntax;
use crate::ui::input::{InputKey, TextInput};
use crate::ui::theme::Theme;
use commands::Command;
use document::Document;
use session::{Session, Settings, TabState};

pub const TITLE_H: f32 = 34.0;
pub const STATUS_H: f32 = 24.0;
pub const FIND_ROW_H: f32 = 38.0;

const TIMER_BLINK: usize = 1;
const TIMER_PERSIST: usize = 2;
const TIMER_DRAG: usize = 3;
const TIMER_STATUS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StatusItem {
    Position,
    Language,
    Indent,
    Encoding,
    Eol,
    Zoom,
}

/// Something clickable, recorded during paint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    MenuBar(usize),
    Tab(usize),
    TabClose(usize),
    NewTab,
    Caption,
    Min,
    Max,
    Close,
    Editor,
    FindInput,
    ReplaceInput,
    FindToggle(u8),
    FindPrev,
    FindNext,
    FindClose,
    ReplaceExpand,
    ReplaceOne,
    ReplaceAll,
    Status(StatusItem),
    MenuItem(usize),
    MenuPanel,
    PaletteInput,
    PaletteItem(usize),
    PalettePanel,
    GotoInput,
    PromptButton(usize),
    Modal,
    /// The unfocused split pane.
    OtherPane,
    /// The split divider (drag to resize).
    Divider,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Focus {
    Editor,
    Find,
    Replace,
    Goto,
    Palette,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MenuKind {
    Bar(usize),
    Status(StatusItem),
    Tab(usize),
    Editor,
}

#[derive(Debug, Clone)]
pub struct MenuEntry {
    pub label: String,
    pub hint: String,
    pub cmd: Option<Command>,
    pub checked: bool,
}

pub struct Menu {
    pub kind: MenuKind,
    pub items: Vec<MenuEntry>,
    pub anchor: (f32, f32),
    pub upward: bool,
    pub hover: Option<usize>,
}

pub struct Palette {
    pub input: TextInput,
    pub items: Vec<usize>,
    pub selected: usize,
    pub scroll: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PromptKind {
    CloseTab(u64),
    CloseWindow,
}

pub struct Prompt {
    pub kind: PromptKind,
    pub title: String,
    pub message: String,
    pub buttons: Vec<&'static str>,
    pub default: usize,
}

/// Split view: the unfocused pane shows doc `other`. When both panes show
/// the same doc, the unfocused pane's carets/scroll are `parked` here and
/// swapped in to paint (`fix_split` keeps that invariant).
pub struct Split {
    pub other: u64,
    parked: Option<crate::editor::ViewSnap>,
    pub focus_right: bool,
    pub ratio: f32,
}

pub struct FindBar {
    pub open: bool,
    pub replace: bool,
    pub query: TextInput,
    pub replacement: TextInput,
    pub opts: SearchOptions,
    origin: usize,
}

pub struct App {
    pub gfx: Gfx,
    pub theme: Theme,
    pub settings: Settings,
    pub docs: Vec<Document>,
    pub active: usize,
    next_id: u64,
    pub focus: Focus,
    pub find: FindBar,
    pub goto: Option<TextInput>,
    pub palette: Option<Palette>,
    pub menu: Option<Menu>,
    pub prompt: Option<Prompt>,
    pub hits: Vec<(Rect, Target)>,
    pub mouse: Option<(f32, f32)>,
    hover: Option<Target>,
    pub size: (f32, f32),
    pub caret_on: bool,
    pub focused: bool,
    pub status: Option<String>,
    closed: Vec<PathBuf>,
    /// Last copy: text, per-selection parts, whole-line copy (no selection).
    clip_meta: Option<(String, Vec<String>, bool)>,
    pub tab_scroll: f32,
    title_cache: String,
    first_frame: bool,
    hwnd: HWND,
    selecting: bool,
    pub split: Option<Split>,
    /// Dragging a tab: (current index, press x, moved yet).
    tab_drag: Option<(usize, f32, bool)>,
    divider_drag: bool,
}

fn same_file(a: &Path, b: &Path) -> bool {
    let ca = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca == cb
}

/// Subsequence fuzzy score (higher is better), None if no match.
pub fn fuzzy_score(query: &str, label: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let label_l: Vec<char> = label.to_lowercase().chars().collect();
    let mut score = 0i32;
    let mut li = 0usize;
    let mut prev_match: Option<usize> = None;
    for qc in query.to_lowercase().chars().filter(|c| !c.is_whitespace()) {
        let found = (li..label_l.len()).find(|&i| label_l[i] == qc)?;
        score += 1;
        if prev_match.map(|p| p + 1 == found).unwrap_or(false) {
            score += 4;
        }
        if found == 0 || !label_l[found - 1].is_alphanumeric() {
            score += 6;
        }
        score -= (found - li).min(10) as i32 / 3;
        prev_match = Some(found);
        li = found + 1;
    }
    // Scattered single-letter hits ("tog" in "Save with Encoding") are noise:
    // require roughly two points per typed character.
    let typed = query.chars().filter(|c| !c.is_whitespace()).count() as i32;
    (score >= typed * 2).then_some(score)
}

#[cfg(test)]
mod tests {
    use super::fuzzy_score;

    #[test]
    fn fuzzy_prefers_word_starts_and_drops_noise() {
        assert!(fuzzy_score("tog", "Toggle Line Comment").is_some());
        assert!(fuzzy_score("tog", "Save with Encoding: UTF-8").is_none());
        assert!(fuzzy_score("gl", "Go to Line…").is_some());
        assert!(fuzzy_score("tlc", "Toggle Line Comment").unwrap() > fuzzy_score("tlc", "Trim Trailing Whitespace").unwrap_or(-1));
    }
}

impl App {
    pub fn new(hwnd: HWND, dpi: f32, cli: &[PathBuf]) -> App {
        crate::prof("app new");
        let settings = Settings::load();
        let theme = if settings.dark { Theme::dark() } else { Theme::light() };
        let gfx = Gfx::new(hwnd, dpi, settings.font_size, include_bytes!("../../assets/brand/icon-32.bgra")).expect("Direct2D init");
        crate::prof("gfx ready");
        window::set_border_color(hwnd, 0x262626, settings.dark);
        let mut app = App {
            gfx,
            theme,
            settings,
            docs: Vec::new(),
            active: 0,
            next_id: 1,
            focus: Focus::Editor,
            find: FindBar {
                open: false,
                replace: false,
                query: TextInput::new("Find"),
                replacement: TextInput::new("Replace"),
                opts: SearchOptions::default(),
                origin: 0,
            },
            goto: None,
            palette: None,
            menu: None,
            prompt: None,
            hits: Vec::new(),
            mouse: None,
            hover: None,
            size: (0.0, 0.0),
            caret_on: true,
            focused: true,
            status: None,
            closed: Vec::new(),
            clip_meta: None,
            tab_scroll: 0.0,
            title_cache: String::new(),
            first_frame: false,
            hwnd,
            selecting: false,
            split: None,
            tab_drag: None,
            divider_drag: false,
        };
        app.apply_theme_border();
        app.restore(cli);
        crate::prof("session restored");
        // Compile + parse the active tab off-thread while the render target
        // is created and the chrome paints.
        let active = app.active;
        app.docs[active].editor.parse_in_background();
        app.gfx.warm_up();
        crate::prof("render target ready");
        app
    }

    fn apply_theme_border(&self) {
        let border = if self.settings.dark { 0x262626 } else { 0xD4D4D4 };
        window::set_border_color(self.hwnd, border, self.settings.dark);
    }

    // ------------------------------------------------------------ documents

    fn new_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn next_untitled(&self) -> usize {
        self.docs.iter().map(|d| d.untitled).max().unwrap_or(0) + 1
    }

    pub fn doc(&self) -> &Document {
        &self.docs[self.active]
    }

    pub fn doc_mut(&mut self) -> &mut Document {
        &mut self.docs[self.active]
    }

    fn new_tab(&mut self) {
        let id = self.new_id();
        let n = self.next_untitled();
        self.docs.push(Document::untitled(id, n, self.settings.wrap));
        self.active = self.docs.len() - 1;
        self.focus = Focus::Editor;
    }

    /// The single blank, clean, untitled tab gets replaced by an opened file.
    fn is_blank(&self, i: usize) -> bool {
        let d = &self.docs[i];
        d.path.is_none() && !d.is_dirty() && d.editor.buffer.len_chars() == 0
    }

    pub fn open_path(&mut self, path: &Path) -> bool {
        if let Some(i) = self.docs.iter().position(|d| d.path.as_deref().map(|p| same_file(p, path)).unwrap_or(false)) {
            self.active = i;
            return true;
        }
        if path.is_dir() {
            self.set_status(format!("{} is a folder", path.display()));
            return false;
        }
        let id = self.new_id();
        match Document::open(id, path, self.settings.wrap) {
            Ok(doc) => {
                let replace_blank = self.docs.len() == 1 && self.is_blank(0);
                if replace_blank {
                    self.docs[0] = doc;
                    self.active = 0;
                } else {
                    self.docs.push(doc);
                    self.active = self.docs.len() - 1;
                }
                self.focus = Focus::Editor;
                self.closed.retain(|p| !same_file(p, path));
                true
            }
            Err(e) => {
                self.set_status(format!("Can't open {}: {e}", path.display()));
                false
            }
        }
    }

    fn restore(&mut self, cli: &[PathBuf]) {
        let session = Session::load();
        if self.settings.restore_session {
            for tab in &session.tabs {
                self.restore_tab(tab);
            }
            if !self.docs.is_empty() {
                self.active = session.active.min(self.docs.len() - 1);
            }
        }
        for path in cli {
            self.open_path(path);
        }
        if self.docs.is_empty() {
            self.new_tab();
        }
    }

    fn restore_tab(&mut self, tab: &TabState) {
        let draft = tab.draft.as_deref().and_then(session::read_draft);
        let id = self.new_id();
        let mut doc = match (&tab.path, &draft) {
            (Some(p), _) if p.is_file() => match Document::open(id, p, self.settings.wrap) {
                Ok(d) => d,
                Err(_) => return,
            },
            (_, Some(_)) => {
                let n = self.next_untitled();
                let mut d = Document::untitled(id, n, self.settings.wrap);
                d.path = tab.path.clone();
                if let Some(p) = &d.path {
                    d.editor.set_language(syntax::for_path(Some(p)));
                }
                d
            }
            _ => return,
        };
        if let Some(text) = &draft {
            doc.apply_draft(text);
            let enc = Encoding::from_key(&tab.encoding).unwrap_or(doc.encoding);
            let eol = Eol::from_key(&tab.eol).unwrap_or(doc.eol);
            if doc.path.as_ref().map(|p| !p.is_file()).unwrap_or(true) {
                doc.set_saved_meta(enc, eol);
                doc.editor.buffer.mark_unsaved();
            } else {
                doc.encoding = enc;
                doc.eol = eol;
            }
            if let Some(name) = &tab.draft {
                doc.draft = name.clone();
            }
        }
        if let Some(lang) = syntax::by_id(&tab.lang) {
            if lang.id != doc.editor.lang.id {
                doc.editor.set_language(lang);
            }
        }
        if let Some(w) = tab.wrap {
            doc.editor.wrap = w;
        }
        let len = doc.editor.buffer.len_chars();
        doc.editor.set_caret(tab.caret.min(len));
        doc.editor.scroll.line = tab.scroll_line.min(doc.editor.buffer.len_lines().saturating_sub(1));
        if doc.path.is_none() && doc.untitled == 0 {
            doc.untitled = self.next_untitled();
        }
        self.docs.push(doc);
    }

    /// Write session + drafts (debounced while typing, synchronous on exit).
    pub fn persist(&mut self) {
        self.persist_with(false);
    }

    pub fn persist_now(&mut self) {
        self.persist_with(true);
    }

    fn persist_with(&mut self, sync: bool) {
        let mut tabs = Vec::new();
        let mut keep = Vec::new();
        let restore = self.settings.restore_session;
        for doc in &mut self.docs {
            let dirty = doc.is_dirty();
            if doc.path.is_none() && !dirty {
                continue;
            }
            let draft = if dirty && restore {
                let version = doc.editor.buffer.version();
                if doc.draft_version != version {
                    session::write_draft(&doc.draft, doc.editor.buffer.rope.clone(), sync);
                    doc.draft_version = version;
                }
                keep.push(doc.draft.clone());
                Some(doc.draft.clone())
            } else {
                None
            };
            tabs.push(TabState {
                path: doc.path.clone(),
                caret: doc.editor.primary_sel().head,
                scroll_line: doc.editor.scroll.line,
                draft,
                encoding: doc.encoding.key().to_string(),
                eol: doc.eol.label().to_string(),
                lang: doc.editor.lang.id.to_string(),
                wrap: Some(doc.editor.wrap),
            });
        }
        let active_path_index = {
            let mut idx = 0;
            let mut count = 0;
            for (i, doc) in self.docs.iter().enumerate() {
                if doc.path.is_none() && !doc.is_dirty() {
                    continue;
                }
                if i == self.active {
                    idx = count;
                }
                count += 1;
            }
            idx
        };
        let window = window::placement(self.hwnd).map(|p| {
            let r = p.rcNormalPosition;
            [r.left, r.top, r.right, r.bottom, p.showCmd as i32]
        });
        let session = Session { active: active_path_index, tabs, window };
        session.save();
        session::prune_drafts(&keep);
    }

    fn schedule_persist(&self, host: &Host) {
        host.set_timer(TIMER_PERSIST, 700);
    }

    pub fn set_status(&mut self, msg: String) {
        self.status = Some(msg);
    }

    // ------------------------------------------------------------ save / close

    fn save_index(&mut self, host: &Host, i: usize) -> bool {
        match self.docs[i].path.clone() {
            Some(p) => self.save_to(host, i, &p),
            None => {
                self.save_as(host, i, None);
                false
            }
        }
    }

    fn save_to(&mut self, host: &Host, i: usize, path: &Path) -> bool {
        match self.docs[i].save_to(path) {
            Ok(()) => {
                self.set_status(format!("Saved {}", path.display()));
                host.set_timer(TIMER_STATUS, 3000);
                if session::is_settings_file(path) {
                    self.reload_settings();
                }
                self.schedule_persist(host);
                true
            }
            Err(e) => {
                self.set_status(format!("Can't save {}: {e}", path.display()));
                false
            }
        }
    }

    /// Save As dialog (deferred: it runs a nested message loop). `then`
    /// runs after a successful save (e.g. close the tab).
    fn save_as(&mut self, _host: &Host, i: usize, then: Option<fn(&mut App, &mut Host, u64)>) {
        let doc = &self.docs[i];
        let id = doc.id;
        let dir = doc.path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)).or_else(|| std::env::current_dir().ok());
        let name = match &doc.path {
            Some(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            None => {
                // Suggest the first line as the file name, like Notepad.
                let first = doc.editor.buffer.line_text(0);
                let clean: String = first.chars().filter(|c| c.is_alphanumeric() || " -_".contains(*c)).take(40).collect();
                if clean.trim().is_empty() { format!("Untitled-{}", doc.untitled) } else { clean.trim().to_string() }
            }
        };
        let hwnd = self.hwnd;
        window::defer(move || {
            let chosen = dialogs::save_file(hwnd, dir.as_deref(), &name);
            if let Some(path) = chosen {
                window::with(|app: &mut App, host| {
                    if let Some(i) = app.docs.iter().position(|d| d.id == id) {
                        if app.save_to(host, i, &path) {
                            if let Some(f) = then {
                                f(app, host, id);
                            }
                        }
                    }
                    host.invalidate();
                });
            }
        });
    }

    fn request_close_tab(&mut self, host: &Host, i: usize) {
        if i >= self.docs.len() {
            return;
        }
        if self.docs[i].is_dirty() {
            self.active = i;
            self.prompt = Some(Prompt {
                kind: PromptKind::CloseTab(self.docs[i].id),
                title: format!("Save changes to {}?", self.docs[i].title()),
                message: "Your changes will be lost if you don't save them.".into(),
                buttons: vec!["Save", "Don't Save", "Cancel"],
                default: 0,
            });
        } else {
            self.close_tab(host, i);
        }
    }

    fn close_tab(&mut self, host: &Host, i: usize) {
        let doc = self.docs.remove(i);
        if let Some(p) = doc.path {
            self.closed.push(p);
        }
        if self.docs.is_empty() {
            self.new_tab();
        }
        if self.active > i || self.active >= self.docs.len() {
            self.active = self.active.saturating_sub(1).min(self.docs.len() - 1);
        }
        self.schedule_persist(host);
    }

    fn close_by_id(app: &mut App, host: &mut Host, id: u64) {
        if let Some(i) = app.docs.iter().position(|d| d.id == id) {
            app.close_tab(host, i);
        }
    }

    fn prompt_choose(&mut self, host: &mut Host, choice: usize) {
        let Some(prompt) = self.prompt.take() else { return };
        let label = prompt.buttons.get(choice).copied().unwrap_or("Cancel");
        match (prompt.kind, label) {
            (_, "Cancel") => {}
            (PromptKind::CloseTab(id), "Save") => {
                if let Some(i) = self.docs.iter().position(|d| d.id == id) {
                    if self.docs[i].path.is_some() {
                        if self.save_index(host, i) {
                            self.close_tab(host, i);
                        }
                    } else {
                        self.save_as(host, i, Some(App::close_by_id));
                    }
                }
            }
            (PromptKind::CloseTab(id), _) => App::close_by_id(self, host, id),
            (PromptKind::CloseWindow, "Save All") => {
                let mut ok = true;
                for i in 0..self.docs.len() {
                    if self.docs[i].is_dirty() {
                        if self.docs[i].path.is_some() {
                            ok &= self.save_index(host, i);
                        } else {
                            ok = false;
                            self.active = i;
                            self.set_status("Save untitled tabs first (Ctrl+S), then close again".into());
                        }
                    }
                }
                if ok {
                    self.persist_now();
                    host.destroy();
                }
            }
            (PromptKind::CloseWindow, _) => {
                for d in &mut self.docs {
                    d.editor.buffer.mark_saved();
                }
                self.persist_now();
                host.destroy();
            }
        }
    }

    fn on_close_requested(&mut self) -> bool {
        if self.settings.restore_session {
            self.persist_now();
            return true;
        }
        let dirty = self.docs.iter().filter(|d| d.is_dirty()).count();
        if dirty == 0 {
            self.persist_now();
            return true;
        }
        self.prompt = Some(Prompt {
            kind: PromptKind::CloseWindow,
            title: if dirty == 1 { "Save changes before closing?".into() } else { format!("Save changes to {dirty} files before closing?") },
            message: "Unsaved changes will be lost. Turn on session restore to keep them automatically.".into(),
            buttons: vec!["Save All", "Don't Save", "Cancel"],
            default: 0,
        });
        false
    }

    fn reload_settings(&mut self) {
        let new = Settings::load();
        let font_changed = new.font_size != self.settings.font_size;
        let theme_changed = new.dark != self.settings.dark;
        self.settings = new;
        if font_changed {
            let _ = self.gfx.set_mono_size(self.settings.font_size);
            self.invalidate_views();
        }
        if theme_changed {
            self.theme = if self.settings.dark { Theme::dark() } else { Theme::light() };
            self.apply_theme_border();
            self.invalidate_views();
        }
        self.set_status("Settings applied".into());
    }

    fn invalidate_views(&mut self) {
        for d in &mut self.docs {
            d.editor.view.invalidate();
        }
    }

    fn check_external_changes(&mut self) {
        let mut reloaded = Vec::new();
        let mut conflicts = Vec::new();
        for d in &mut self.docs {
            if d.changed_on_disk() {
                if d.is_dirty() {
                    conflicts.push(d.title());
                    d.disk_mtime = d.path.as_ref().and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
                } else if d.reload().is_ok() {
                    reloaded.push(d.title());
                }
            }
        }
        if !conflicts.is_empty() {
            self.set_status(format!("{} changed on disk (you have unsaved edits)", conflicts.join(", ")));
        } else if !reloaded.is_empty() {
            self.set_status(format!("Reloaded {}", reloaded.join(", ")));
        }
    }

    // ------------------------------------------------------------ layout

    pub fn find_height(&self) -> f32 {
        match (self.find.open, self.find.replace) {
            (false, _) => 0.0,
            (true, false) => FIND_ROW_H,
            (true, true) => FIND_ROW_H * 2.0 - 8.0,
        }
    }

    /// Everything between the title/find bar and the status bar.
    fn content_rect(&self) -> Rect {
        let top = TITLE_H + self.find_height();
        Rect::new(0.0, top, self.size.0, (self.size.1 - top - STATUS_H).max(0.0))
    }

    /// (focused pane, Some((other pane, divider hit area)) when split).
    fn pane_rects(&self) -> (Rect, Option<(Rect, Rect)>) {
        let a = self.content_rect();
        let Some(sp) = &self.split else { return (a, None) };
        let lw = (a.w * sp.ratio).round().clamp(160.0_f32.min(a.w / 2.0), (a.w - 160.0).max(a.w / 2.0));
        let left = Rect::new(a.x, a.y, lw, a.h);
        let right = Rect::new(a.x + lw + 1.0, a.y, (a.w - lw - 1.0).max(0.0), a.h);
        let divider = Rect::new(a.x + lw - 3.0, a.y, 7.0, a.h);
        if sp.focus_right { (right, Some((left, divider))) } else { (left, Some((right, divider))) }
    }

    /// The focused editor's rect.
    pub fn editor_rect(&self) -> Rect {
        self.pane_rects().0
    }

    // ------------------------------------------------------------ split view

    fn toggle_split(&mut self) {
        if self.split.take().is_some() {
            return;
        }
        let ed = &self.docs[self.active].editor;
        self.split = Some(Split { other: self.docs[self.active].id, parked: Some(ed.snapshot()), focus_right: true, ratio: 0.5 });
    }

    /// Keep the parked-view invariant after the active tab changed.
    fn fix_split(&mut self) {
        let Some(other) = self.split.as_ref().map(|s| s.other) else { return };
        let Some(oi) = self.docs.iter().position(|d| d.id == other) else {
            self.split = None; // the other pane's file was closed
            return;
        };
        let shared = self.docs[self.active].id == other;
        let sp = self.split.as_mut().unwrap();
        match (shared, sp.parked.is_some()) {
            // Focused pane moved off the shared doc: the other pane takes
            // its parked view back as the doc's live view.
            (false, true) => {
                let mut snap = sp.parked.take().unwrap();
                self.docs[oi].editor.swap_view(&mut snap);
            }
            // Focused pane switched to the doc the other pane shows.
            (true, false) => sp.parked = Some(self.docs[self.active].editor.snapshot()),
            _ => {}
        }
    }

    fn focus_other_pane(&mut self) {
        let cur = self.docs[self.active].id;
        let Some(sp) = self.split.as_mut() else { return };
        if cur == sp.other {
            if let Some(p) = sp.parked.as_mut() {
                self.docs[self.active].editor.swap_view(p);
            }
        } else if let Some(oi) = self.docs.iter().position(|d| d.id == sp.other) {
            sp.other = cur;
            self.active = oi;
        }
        sp.focus_right = !sp.focus_right;
        self.focus = Focus::Editor;
        // Hit regions swap roles until the next paint.
        for (_, t) in &mut self.hits {
            *t = match *t {
                Target::Editor => Target::OtherPane,
                Target::OtherPane => Target::Editor,
                other => other,
            };
        }
    }

    /// Run `f` on the unfocused pane's editor view.
    fn with_other_pane(&mut self, f: impl FnOnce(&mut crate::editor::Editor, &Gfx, &Theme)) {
        let Some(sp) = self.split.as_mut() else { return };
        let Some(oi) = self.docs.iter().position(|d| d.id == sp.other) else { return };
        let ed = &mut self.docs[oi].editor;
        if oi == self.active {
            let Some(mut snap) = sp.parked.take() else { return };
            ed.swap_view(&mut snap);
            f(ed, &self.gfx, &self.theme);
            ed.swap_view(&mut snap);
            sp.parked = Some(snap);
        } else {
            f(ed, &self.gfx, &self.theme);
        }
    }

    fn paint_other_pane(&mut self) {
        let Some((rect, divider)) = self.pane_rects().1 else { return };
        let opts = PaintOpts { focused: false, caret_on: false, show_whitespace: self.settings.show_whitespace, mouse: self.mouse };
        self.with_other_pane(|ed, gfx, theme| {
            ed.layout_view(gfx, rect);
            ed.paint(gfx, theme, &opts);
        });
        let line_x = if self.split.as_ref().map(|s| s.focus_right).unwrap_or(false) { rect.right() } else { rect.x - 1.0 };
        self.gfx.fill(Rect::new(line_x, rect.y, 1.0, rect.h), self.theme.border);
        self.hits.push((rect, Target::OtherPane));
        self.hits.push((divider, Target::Divider));
    }

    fn layout_editor(&mut self) {
        let r = self.editor_rect();
        let i = self.active;
        self.docs[i].editor.layout_view(&self.gfx, r);
    }

    fn target_at(&self, x: f32, y: f32) -> Option<Target> {
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, t)| *t)
    }

    /// Scroll the primary caret into view.
    fn reveal(&mut self, center: bool) {
        self.layout_editor();
        let i = self.active;
        let head = self.docs[i].editor.primary_sel().head;
        let (gfx, theme) = (&self.gfx, &self.theme);
        self.docs[i].editor.reveal(gfx, theme, head, center);
    }

    fn bump_caret(&mut self, host: &Host) {
        self.caret_on = true;
        host.set_timer(TIMER_BLINK, 530);
    }

    // ------------------------------------------------------------ commands

    pub fn exec(&mut self, host: &mut Host, cmd: Command) {
        use Command::*;
        self.menu = None;
        let i = self.active;
        let mut reveal = false;
        match cmd {
            NewTab => self.new_tab(),
            Open => {
                let hwnd = self.hwnd;
                let dir = self.doc().path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf));
                window::defer(move || {
                    let paths = dialogs::open_files(hwnd, dir.as_deref());
                    window::with(|app: &mut App, host| {
                        for p in &paths {
                            app.open_path(p);
                        }
                        app.schedule_persist(host);
                        host.invalidate();
                    });
                });
            }
            Save => {
                self.save_index(host, i);
            }
            SaveAs => self.save_as(host, i, None),
            SaveAll => {
                let mut skipped = 0;
                for j in 0..self.docs.len() {
                    if self.docs[j].is_dirty() {
                        if self.docs[j].path.is_some() {
                            self.save_index(host, j);
                        } else {
                            skipped += 1;
                        }
                    }
                }
                if skipped > 0 {
                    self.set_status(format!("Saved all files ({skipped} untitled tab(s) need Save As)"));
                }
            }
            CloseTab => self.request_close_tab(host, i),
            CloseOtherTabs => {
                let keep_id = self.docs[i].id;
                let mut kept_dirty = 0;
                let mut j = 0;
                while j < self.docs.len() {
                    if self.docs[j].id != keep_id && !self.docs[j].is_dirty() {
                        let d = self.docs.remove(j);
                        if let Some(p) = d.path {
                            self.closed.push(p);
                        }
                    } else {
                        if self.docs[j].id != keep_id {
                            kept_dirty += 1;
                        }
                        j += 1;
                    }
                }
                self.active = self.docs.iter().position(|d| d.id == keep_id).unwrap_or(0);
                if kept_dirty > 0 {
                    self.set_status(format!("Kept {kept_dirty} tab(s) with unsaved changes"));
                }
            }
            ReopenClosed => {
                if let Some(p) = self.closed.pop() {
                    self.open_path(&p);
                }
            }
            Exit => host.request_close(),
            Undo => {
                self.doc_mut().editor.undo();
                reveal = true;
            }
            Redo => {
                self.doc_mut().editor.redo();
                reveal = true;
            }
            Copy | Cut => {
                let ed = &self.docs[i].editor;
                let mut parts = Vec::new();
                let whole_lines = ed.sels.iter().all(|s| s.is_empty());
                for s in &ed.sels {
                    if s.is_empty() {
                        let line = ed.buffer.rope.char_to_line(s.head);
                        parts.push(format!("{}\n", ed.buffer.line_text(line)));
                    } else {
                        parts.push(ed.buffer.slice_string(s.range()));
                    }
                }
                let text = if whole_lines { parts.concat() } else { parts.join("\n") };
                clipboard::set(self.hwnd, &text);
                self.clip_meta = Some((text, parts, whole_lines));
                if cmd == Cut {
                    let ed = &mut self.docs[i].editor;
                    if whole_lines {
                        ed.delete_lines();
                    } else {
                        ed.replace_each(crate::text::buffer::EditKind::Other, |_| String::new());
                    }
                    reveal = true;
                }
            }
            Paste => {
                if let Some(text) = clipboard::get(self.hwnd) {
                    let n = self.docs[i].editor.sels.len();
                    // A whole-line copy pastes as whole lines above the carets.
                    if let Some((t, parts, true)) = &self.clip_meta {
                        let ed = &mut self.docs[i].editor;
                        if *t == text && ed.sels.iter().all(|s| s.is_empty()) {
                            let line_text = if parts.len() == n && n > 1 { None } else { Some(text.clone()) };
                            let rope = ed.buffer.rope.clone();
                            let edits: Vec<(std::ops::Range<usize>, String)> = ed
                                .sels
                                .iter()
                                .enumerate()
                                .map(|(k, s)| {
                                    let at = rope.line_to_char(rope.char_to_line(s.head));
                                    (at..at, line_text.clone().unwrap_or_else(|| parts[k].clone()))
                                })
                                .collect();
                            let mut dedup = edits.clone();
                            dedup.dedup_by_key(|e| e.0.start);
                            let after = ed.sels.iter().map(|s| Selection::new(crate::editor::map_pos(s.anchor, &dedup), crate::editor::map_pos(s.head, &dedup))).collect();
                            ed.apply(dedup, after, crate::text::buffer::EditKind::Other);
                            self.reveal(false);
                            self.schedule_persist(host);
                            host.invalidate();
                            return;
                        }
                    }
                    let parts = match &self.clip_meta {
                        Some((t, parts, _)) if *t == text && parts.len() == n && n > 1 => Some(parts.clone()),
                        _ => {
                            let lines: Vec<String> = text.split('\n').map(String::from).collect();
                            (n > 1 && lines.len() == n).then_some(lines)
                        }
                    };
                    let ed = &mut self.docs[i].editor;
                    match parts {
                        Some(p) => ed.insert_per_selection(&p),
                        None => ed.replace_each(crate::text::buffer::EditKind::Other, |_| text.clone()),
                    }
                    reveal = true;
                }
            }
            SelectAll => self.doc_mut().editor.select_all(),
            Find | Replace => self.open_find(cmd == Replace),
            FindNext | FindPrev => {
                if self.find.query.is_empty() {
                    self.open_find(false);
                } else {
                    self.run_search();
                    let ed = &mut self.docs[i].editor;
                    if !ed.select_match(cmd == FindNext) {
                        self.set_status("No matches".into());
                    }
                    self.reveal(true);
                }
            }
            GotoLine => {
                let mut input = TextInput::new("");
                input.placeholder = "Line number, or line:column";
                self.goto = Some(input);
                self.focus = Focus::Goto;
            }
            ToggleComment => {
                self.doc_mut().editor.toggle_comment();
                reveal = true;
            }
            DuplicateLine => {
                self.doc_mut().editor.duplicate_lines();
                reveal = true;
            }
            DeleteLine => {
                self.doc_mut().editor.delete_lines();
                reveal = true;
            }
            MoveLineUp | MoveLineDown => {
                self.doc_mut().editor.move_lines(cmd == MoveLineUp);
                reveal = true;
            }
            Indent => self.doc_mut().editor.indent_lines(),
            Outdent => self.doc_mut().editor.outdent_lines(),
            UpperCase | LowerCase => self.doc_mut().editor.convert_case(cmd == UpperCase),
            TrimTrailing => self.doc_mut().editor.trim_trailing_whitespace(),
            SelectLine => {
                self.doc_mut().editor.select_lines();
                reveal = true;
            }
            SelectNextOccurrence => {
                self.doc_mut().editor.select_next_occurrence();
                reveal = true;
            }
            SelectAllOccurrences => self.doc_mut().editor.select_all_occurrences(),
            AddCaretAbove | AddCaretBelow => {
                self.layout_editor();
                let (gfx, theme) = (&self.gfx, &self.theme);
                self.docs[i].editor.add_caret_vertical(gfx, theme, cmd == AddCaretBelow);
                reveal = true;
            }
            CommandPalette => self.open_palette(),
            ToggleWrap => {
                let ed = &mut self.docs[i].editor;
                ed.wrap = !ed.wrap;
                ed.scroll.x = 0.0;
                ed.view.invalidate();
                reveal = true;
            }
            ToggleWhitespace => {
                self.settings.show_whitespace = !self.settings.show_whitespace;
                self.settings.save();
            }
            ZoomIn | ZoomOut | ZoomReset => {
                let size = match cmd {
                    ZoomIn => (self.settings.font_size + 1.0).min(40.0),
                    ZoomOut => (self.settings.font_size - 1.0).max(8.0),
                    _ => Settings::default().font_size,
                };
                if size != self.settings.font_size {
                    self.settings.font_size = size;
                    let _ = self.gfx.set_mono_size(size);
                    self.invalidate_views();
                    self.settings.save();
                }
                self.set_status(format!("Zoom {}%", (size / Settings::default().font_size * 100.0).round()));
                host.set_timer(TIMER_STATUS, 1500);
            }
            ToggleTheme => {
                self.settings.dark = !self.settings.dark;
                self.theme = if self.settings.dark { Theme::dark() } else { Theme::light() };
                self.apply_theme_border();
                self.invalidate_views();
                self.settings.save();
            }
            Fold | Unfold => self.doc_mut().editor.fold_caret(cmd == Fold),
            FoldAll => self.doc_mut().editor.fold_all(),
            UnfoldAll => self.doc_mut().editor.unfold_all(),
            ToggleBookmark => {
                let line = self.doc().editor.caret_line_col().0;
                self.doc_mut().editor.toggle_bookmark(line);
            }
            NextBookmark | PrevBookmark => {
                let ed = &mut self.docs[i].editor;
                match ed.bookmark_target(cmd == NextBookmark) {
                    Some(line) => {
                        let pos = ed.buffer.rope.line_to_char(line);
                        ed.set_caret(pos);
                        self.reveal(true);
                    }
                    None => self.set_status("No bookmarks (Ctrl+F2 to add)".into()),
                }
            }
            NextTab | PrevTab => {
                let n = self.docs.len();
                self.active = if cmd == NextTab { (i + 1) % n } else { (i + n - 1) % n };
                self.focus = Focus::Editor;
            }
            ToggleRestoreSession => {
                self.settings.restore_session = !self.settings.restore_session;
                self.settings.save();
            }
            ToggleSplit => self.toggle_split(),
            FocusOtherPane => self.focus_other_pane(),
            OpenSettingsFile => {
                self.settings.save();
                self.open_path(&session::settings_path());
            }
            SetLanguage(id) => {
                if let Some(lang) = syntax::by_id(id) {
                    self.doc_mut().editor.set_language(lang);
                }
            }
            SetEol(eol) => self.doc_mut().eol = eol,
            SetEncoding(enc) => self.doc_mut().encoding = enc,
            SetIndent(hard, size) => {
                let ed = &mut self.docs[i].editor;
                ed.hard_tabs = hard;
                ed.tab_size = size;
                ed.view.invalidate();
            }
            ReopenWithEncoding(enc) => {
                if self.doc().is_dirty() {
                    self.set_status("Save or undo your changes before reopening with another encoding".into());
                } else if let Err(e) = self.doc_mut().reopen_with(enc) {
                    self.set_status(format!("Can't reopen: {e}"));
                }
            }
            About => {
                self.set_status(format!(
                    "notepad-rs {} · native Win32 + Direct2D · {} languages",
                    env!("CARGO_PKG_VERSION"),
                    syntax::LANGS.len()
                ));
                host.set_timer(TIMER_STATUS, 6000);
            }
        }
        if reveal {
            self.reveal(false);
        }
        if self.active < self.docs.len() && self.find.open {
            self.run_search();
        }
        self.schedule_persist(host);
        self.bump_caret(host);
        host.invalidate();
    }

    // ------------------------------------------------------------ find / goto / palette

    fn open_find(&mut self, replace: bool) {
        let ed = &self.docs[self.active].editor;
        let p = ed.primary_sel();
        if !p.is_empty() && p.end() - p.start() < 500 {
            let text = ed.buffer.slice_string(p.range());
            if !text.contains('\n') {
                self.find.query.set(&text);
            }
        }
        self.find.query.select_all();
        self.find.open = true;
        self.find.replace = replace;
        self.find.origin = p.start();
        self.focus = Focus::Find;
        self.run_search();
    }

    fn close_find(&mut self) {
        self.find.open = false;
        self.focus = Focus::Editor;
        self.docs[self.active].editor.clear_search();
    }

    fn run_search(&mut self) {
        let q = self.find.query.text();
        let opts = self.find.opts.clone();
        self.docs[self.active].editor.update_search(&q, &opts);
    }

    /// Incremental: as the query changes, jump to the first match after
    /// where the search started.
    fn search_incremental(&mut self) {
        self.run_search();
        let origin = self.find.origin;
        let ed = &mut self.docs[self.active].editor;
        if !ed.select_match_from(origin) {
            ed.set_caret(origin.min(ed.buffer.len_chars()));
        }
        self.reveal(true);
    }

    fn goto_submit(&mut self) {
        let Some(input) = self.goto.take() else { return };
        self.focus = Focus::Editor;
        let text = input.text();
        let mut parts = text.trim().split([':', ',']);
        let line: usize = match parts.next().and_then(|l| l.trim().parse().ok()) {
            Some(l) => l,
            None => return,
        };
        let col: usize = parts.next().and_then(|c| c.trim().parse().ok()).unwrap_or(1);
        let ed = &mut self.docs[self.active].editor;
        let line = line.max(1).min(ed.buffer.len_lines()) - 1;
        let pos = ed.buffer.rope.line_to_char(line) + (col.max(1) - 1).min(ed.buffer.line_len(line));
        ed.set_caret(pos);
        self.reveal(true);
    }

    fn open_palette(&mut self) {
        let mut p = Palette { input: TextInput::new("Type a command…"), items: Vec::new(), selected: 0, scroll: 0 };
        p.items = (0..commands::COMMANDS.len()).collect();
        self.palette = Some(p);
        self.focus = Focus::Palette;
    }

    fn filter_palette(&mut self) {
        let Some(p) = &mut self.palette else { return };
        let q = p.input.text();
        let mut scored: Vec<(i32, usize)> = commands::COMMANDS
            .iter()
            .enumerate()
            .filter_map(|(i, c)| fuzzy_score(&q, c.label).map(|s| (s, i)))
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        p.items = scored.into_iter().map(|(_, i)| i).collect();
        p.selected = 0;
        p.scroll = 0;
    }

    fn close_overlays(&mut self) {
        self.palette = None;
        self.goto = None;
        self.menu = None;
        if matches!(self.focus, Focus::Palette | Focus::Goto) {
            self.focus = Focus::Editor;
        }
    }

    // ------------------------------------------------------------ keyboard

    fn on_key(&mut self, host: &mut Host, vk: u16, mods: Mods) -> bool {
        let k = VIRTUAL_KEY(vk);
        if self.prompt.is_some() {
            let n = self.prompt.as_ref().unwrap().buttons.len();
            match k {
                VK_ESCAPE => self.prompt_choose(host, n - 1),
                VK_RETURN => {
                    let d = self.prompt.as_ref().unwrap().default;
                    self.prompt_choose(host, d);
                }
                VK_LEFT | VK_RIGHT | VK_TAB => {
                    let p = self.prompt.as_mut().unwrap();
                    p.default = if k == VK_LEFT || (k == VK_TAB && mods.shift) { (p.default + n - 1) % n } else { (p.default + 1) % n };
                }
                VK_N | VK_D => self.prompt_choose(host, 1),
                VK_S => self.prompt_choose(host, 0),
                _ => {}
            }
            host.invalidate();
            return true;
        }
        if self.menu.is_some() {
            if self.menu_key(host, k) {
                host.invalidate();
                return true;
            }
            self.menu = None;
        }
        // Focused text inputs get first pick.
        match self.focus {
            Focus::Palette => {
                let consumed = self.palette_key(host, k, mods);
                host.invalidate();
                if consumed {
                    return true;
                }
            }
            Focus::Goto => {
                match k {
                    VK_RETURN => self.goto_submit(),
                    VK_ESCAPE => self.close_overlays(),
                    _ => {
                        if let Some(input) = &mut self.goto {
                            input.key(self.hwnd, vk, mods);
                        }
                    }
                }
                self.bump_caret(host);
                host.invalidate();
                if !mods.ctrl || matches!(k, VK_A | VK_C | VK_V | VK_X) || k == VK_RETURN || k == VK_ESCAPE {
                    return true;
                }
            }
            Focus::Find | Focus::Replace => {
                let in_replace = self.focus == Focus::Replace;
                let handled = match k {
                    VK_ESCAPE => {
                        self.close_find();
                        true
                    }
                    VK_RETURN if in_replace && mods.ctrl && mods.alt => {
                        self.replace_all();
                        true
                    }
                    VK_RETURN if in_replace => {
                        self.replace_one();
                        true
                    }
                    VK_RETURN => {
                        self.exec(host, if mods.shift { Command::FindPrev } else { Command::FindNext });
                        true
                    }
                    VK_TAB if self.find.replace => {
                        self.focus = if in_replace { Focus::Find } else { Focus::Replace };
                        true
                    }
                    VK_C | VK_W | VK_R if mods.alt && !mods.ctrl => {
                        match k {
                            VK_C => self.find.opts.case_sensitive ^= true,
                            VK_W => self.find.opts.whole_word ^= true,
                            _ => self.find.opts.regex ^= true,
                        }
                        self.search_incremental();
                        true
                    }
                    _ => {
                        let input = if in_replace { &mut self.find.replacement } else { &mut self.find.query };
                        match input.key(self.hwnd, vk, mods) {
                            InputKey::Changed => {
                                if !in_replace {
                                    self.search_incremental();
                                }
                                true
                            }
                            InputKey::Handled => true,
                            InputKey::Ignored => false,
                        }
                    }
                };
                if handled {
                    self.bump_caret(host);
                    host.invalidate();
                    return true;
                }
            }
            Focus::Editor => {}
        }
        if let Some(cmd) = commands::lookup(vk, mods) {
            self.exec(host, cmd);
            return true;
        }
        if self.focus == Focus::Editor && self.editor_key(host, k, mods) {
            self.bump_caret(host);
            self.schedule_persist(host);
            host.invalidate();
            return true;
        }
        false
    }

    fn menu_key(&mut self, host: &mut Host, k: VIRTUAL_KEY) -> bool {
        let Some(menu) = &mut self.menu else { return false };
        let n = menu.items.len();
        let step = |from: Option<usize>, down: bool, items: &[MenuEntry]| -> Option<usize> {
            let mut i = from.unwrap_or(if down { n - 1 } else { 0 });
            for _ in 0..n {
                i = if down { (i + 1) % n } else { (i + n - 1) % n };
                if items[i].cmd.is_some() {
                    return Some(i);
                }
            }
            None
        };
        match k {
            VK_ESCAPE => self.menu = None,
            VK_DOWN => menu.hover = step(menu.hover, true, &menu.items),
            VK_UP => menu.hover = step(menu.hover, false, &menu.items),
            VK_LEFT | VK_RIGHT => {
                if let MenuKind::Bar(b) = menu.kind {
                    let count = overlays::MENU_BAR.len();
                    let nb = if k == VK_RIGHT { (b + 1) % count } else { (b + count - 1) % count };
                    self.open_bar_menu(nb);
                    if let Some(m) = &mut self.menu {
                        m.hover = step(None, true, &m.items);
                    }
                }
            }
            VK_RETURN | VK_SPACE => {
                if let Some(cmd) = menu.hover.and_then(|h| menu.items[h].cmd) {
                    self.menu = None;
                    self.exec(host, cmd);
                }
            }
            _ => return false,
        }
        true
    }

    fn palette_key(&mut self, host: &mut Host, k: VIRTUAL_KEY, mods: Mods) -> bool {
        let Some(p) = &mut self.palette else { return false };
        let n = p.items.len();
        match k {
            VK_ESCAPE => self.close_overlays(),
            VK_DOWN => p.selected = if n == 0 { 0 } else { (p.selected + 1) % n },
            VK_UP => p.selected = if n == 0 { 0 } else { (p.selected + n - 1) % n },
            VK_NEXT => p.selected = (p.selected + 10).min(n.saturating_sub(1)),
            VK_PRIOR => p.selected = p.selected.saturating_sub(10),
            VK_RETURN => {
                let cmd = p.items.get(p.selected).map(|i| commands::COMMANDS[*i].cmd);
                self.close_overlays();
                if let Some(cmd) = cmd {
                    self.exec(host, cmd);
                }
            }
            _ => match p.input.key(self.hwnd, k.0, mods) {
                InputKey::Changed => self.filter_palette(),
                InputKey::Handled => {}
                InputKey::Ignored => return mods.ctrl && commands::lookup(k.0, mods) == Some(Command::CommandPalette),
            },
        }
        self.bump_caret(host);
        true
    }

    fn replace_one(&mut self) {
        let (q, r, o) = (self.find.query.text(), self.find.replacement.text(), self.find.opts.clone());
        if !self.docs[self.active].editor.replace_current(&q, &r, &o) {
            self.set_status("No matches".into());
        }
        self.reveal(true);
    }

    fn replace_all(&mut self) {
        let (q, r, o) = (self.find.query.text(), self.find.replacement.text(), self.find.opts.clone());
        let n = self.docs[self.active].editor.replace_all(&q, &r, &o);
        self.set_status(format!("Replaced {n} occurrence{}", if n == 1 { "" } else { "s" }));
        self.run_search();
    }

    fn editor_key(&mut self, host: &mut Host, k: VIRTUAL_KEY, mods: Mods) -> bool {
        let i = self.active;
        self.layout_editor();
        let (gfx, theme) = (&self.gfx, &self.theme);
        let ed = &mut self.docs[i].editor;
        let (shift, ctrl) = (mods.shift, mods.ctrl);
        let mut reveal = true;
        match k {
            VK_LEFT | VK_RIGHT | VK_HOME | VK_END => {
                let right = k == VK_RIGHT;
                let sels: Vec<Selection> = ed
                    .sels
                    .iter()
                    .map(|s| {
                        let rope = &ed.buffer.rope;
                        let pos = match k {
                            VK_LEFT | VK_RIGHT if !shift && !s.is_empty() && !ctrl => {
                                if right { s.end() } else { s.start() }
                            }
                            VK_LEFT if ctrl => ed.word_left(s.head),
                            VK_RIGHT if ctrl => ed.word_right(s.head),
                            VK_LEFT => s.head.saturating_sub(1),
                            VK_RIGHT => (s.head + 1).min(rope.len_chars()),
                            VK_HOME if ctrl => 0,
                            VK_END if ctrl => rope.len_chars(),
                            VK_HOME => {
                                let line = rope.char_to_line(s.head);
                                let start = rope.line_to_char(line);
                                let indent = rope.line(line).chars().take_while(|c| *c == ' ' || *c == '\t').count();
                                if s.head == start + indent { start } else { start + indent }
                            }
                            _ => ed.buffer.line_range(rope.char_to_line(s.head)).end,
                        };
                        if shift { Selection::new(s.anchor, pos) } else { Selection::caret(pos) }
                    })
                    .collect();
                let p = ed.primary;
                ed.set_sels(sels, p);
            }
            VK_UP | VK_DOWN if ctrl && !mods.alt => {
                let dy = if k == VK_UP { -gfx.line_h } else { gfx.line_h };
                ed.scroll_by(gfx, theme, dy);
                reveal = false;
            }
            VK_UP | VK_DOWN => ed.move_vertical(gfx, theme, k == VK_DOWN, shift, 1),
            VK_PRIOR | VK_NEXT => {
                let rows = ed.viewport_rows(gfx).saturating_sub(1).max(1);
                let down = k == VK_NEXT;
                ed.move_vertical(gfx, theme, down, shift, rows);
                let dy = rows as f32 * gfx.line_h;
                ed.scroll_by(gfx, theme, if down { dy } else { -dy });
            }
            VK_BACK => ed.backspace(ctrl),
            VK_DELETE => ed.delete_forward(ctrl),
            VK_RETURN => ed.newline(),
            VK_TAB if ctrl => return false,
            VK_TAB if shift => ed.outdent_lines(),
            VK_TAB => ed.tab(),
            VK_ESCAPE => {
                if !ed.collapse() {
                    if self.find.open {
                        self.close_find();
                    } else {
                        return false;
                    }
                }
                reveal = false;
            }
            _ => return false,
        }
        if reveal {
            let head = self.docs[i].editor.primary_sel().head;
            let (gfx, theme) = (&self.gfx, &self.theme);
            self.docs[i].editor.reveal(gfx, theme, head, false);
        }
        if self.find.open {
            self.run_search();
        }
        let _ = host;
        true
    }

    fn on_char(&mut self, host: &mut Host, c: char) {
        if self.prompt.is_some() || self.menu.is_some() {
            return;
        }
        match self.focus {
            Focus::Palette => {
                if let Some(p) = &mut self.palette {
                    p.input.char(c);
                }
                self.filter_palette();
            }
            Focus::Goto => {
                if let Some(g) = &mut self.goto {
                    g.char(c);
                }
            }
            Focus::Find => {
                self.find.query.char(c);
                self.search_incremental();
            }
            Focus::Replace => self.find.replacement.char(c),
            Focus::Editor => {
                let mut buf = [0u8; 4];
                let s = c.encode_utf8(&mut buf).to_string();
                self.doc_mut().editor.insert_text(&s);
                self.reveal(false);
                if self.find.open {
                    self.run_search();
                }
                self.schedule_persist(host);
            }
        }
        self.bump_caret(host);
        host.invalidate();
    }

    // ------------------------------------------------------------ mouse

    fn on_mouse_down(&mut self, host: &mut Host, x: f32, y: f32, button: Button, mods: Mods, clicks: u32) {
        let target = self.target_at(x, y);
        self.bump_caret(host);
        host.invalidate();
        if self.prompt.is_some() {
            if let Some(Target::PromptButton(b)) = target {
                self.prompt_choose(host, b);
            }
            return;
        }
        if self.menu.is_some() {
            match target {
                Some(Target::MenuItem(idx)) => {
                    let cmd = self.menu.as_ref().and_then(|m| m.items.get(idx)).and_then(|e| e.cmd);
                    self.menu = None;
                    if let Some(cmd) = cmd {
                        self.exec(host, cmd);
                    }
                    return;
                }
                Some(Target::MenuPanel) => return,
                Some(Target::MenuBar(b)) if matches!(self.menu.as_ref().map(|m| m.kind), Some(MenuKind::Bar(cur)) if cur == b) => {
                    self.menu = None;
                    return;
                }
                Some(Target::MenuBar(_)) => {}
                _ => {
                    self.menu = None;
                    return;
                }
            }
        }
        if self.palette.is_some() || self.goto.is_some() {
            match target {
                Some(Target::PaletteItem(idx)) => {
                    let cmd = commands::COMMANDS[idx].cmd;
                    self.close_overlays();
                    self.exec(host, cmd);
                    return;
                }
                Some(Target::PaletteInput) => {
                    if let Some(p) = &mut self.palette {
                        p.input.click(x, mods.shift, clicks);
                    }
                    return;
                }
                Some(Target::GotoInput) => {
                    if let Some(g) = &mut self.goto {
                        g.click(x, mods.shift, clicks);
                    }
                    return;
                }
                Some(Target::PalettePanel) => return,
                _ => self.close_overlays(),
            }
        }
        let Some(target) = target else { return };
        match (target, button) {
            (Target::MenuBar(b), Button::Left) => self.open_bar_menu(b),
            (Target::Tab(t), Button::Middle) | (Target::TabClose(t), Button::Middle) => self.request_close_tab(host, t),
            (Target::Tab(t), Button::Right) => {
                self.active = t;
                self.open_menu(MenuKind::Tab(t), (x, y), false);
            }
            (Target::OtherPane, _) => {
                self.focus_other_pane();
                self.fix_split();
                self.on_mouse_down(host, x, y, button, mods, clicks);
            }
            (Target::Divider, Button::Left) => {
                self.divider_drag = true;
                host.capture();
            }
            (Target::Tab(t), Button::Left) => {
                self.active = t;
                self.tab_drag = Some((t, x, false));
                host.capture();
                self.focus = Focus::Editor;
                if self.find.open {
                    self.run_search();
                }
            }
            (Target::TabClose(t), Button::Left) => self.request_close_tab(host, t),
            (Target::NewTab, Button::Left) => self.new_tab(),
            (Target::Editor, Button::Right) => {
                self.focus = Focus::Editor;
                self.layout_editor();
                let i = self.active;
                let (gfx, theme) = (&self.gfx, &self.theme);
                let ed = &mut self.docs[i].editor;
                let pos = ed.pos_at(gfx, theme, x, y);
                if !ed.sels.iter().any(|s| s.start() <= pos && pos <= s.end() && !s.is_empty()) {
                    ed.set_caret(pos);
                }
                self.open_menu(MenuKind::Editor, (x, y), false);
            }
            (Target::Editor, Button::Left) => {
                self.focus = Focus::Editor;
                self.layout_editor();
                let i = self.active;
                let (gfx, theme) = (&self.gfx, &self.theme);
                self.docs[i].editor.mouse_down(gfx, theme, x, y, clicks, mods.shift, mods.ctrl, mods.alt);
                if self.docs[i].editor.is_dragging() {
                    self.selecting = true;
                    host.capture();
                    host.set_timer(TIMER_DRAG, 30);
                }
            }
            (Target::FindInput, Button::Left) => {
                self.focus = Focus::Find;
                self.find.query.click(x, mods.shift, clicks);
            }
            (Target::ReplaceInput, Button::Left) => {
                self.focus = Focus::Replace;
                self.find.replacement.click(x, mods.shift, clicks);
            }
            (Target::FindToggle(t), Button::Left) => {
                match t {
                    0 => self.find.opts.case_sensitive ^= true,
                    1 => self.find.opts.whole_word ^= true,
                    _ => self.find.opts.regex ^= true,
                }
                self.search_incremental();
            }
            (Target::FindPrev, Button::Left) => self.exec(host, Command::FindPrev),
            (Target::FindNext, Button::Left) => self.exec(host, Command::FindNext),
            (Target::FindClose, Button::Left) => self.close_find(),
            (Target::ReplaceExpand, Button::Left) => {
                self.find.replace = !self.find.replace;
                if !self.find.replace && self.focus == Focus::Replace {
                    self.focus = Focus::Find;
                }
            }
            (Target::ReplaceOne, Button::Left) => self.replace_one(),
            (Target::ReplaceAll, Button::Left) => self.replace_all(),
            (Target::Status(StatusItem::Position), Button::Left) => self.exec(host, Command::GotoLine),
            (Target::Status(StatusItem::Zoom), Button::Left) => self.exec(host, Command::ZoomReset),
            (Target::Status(item), Button::Left) => self.open_menu(MenuKind::Status(item), (x, y), true),
            _ => {}
        }
    }

    fn on_mouse_move(&mut self, host: &mut Host, x: f32, y: f32) {
        self.mouse = Some((x, y));
        if self.divider_drag {
            let a = self.content_rect();
            if let Some(sp) = &mut self.split {
                let frac = ((x - a.x) / a.w.max(1.0)).clamp(0.15, 0.85);
                // Ratio is the left pane's share.
                sp.ratio = frac;
            }
            host.invalidate();
            return;
        }
        if let Some((from, press_x, moved)) = self.tab_drag {
            if !moved && (x - press_x).abs() < 6.0 {
                return;
            }
            self.tab_drag = Some((from, press_x, true));
            let over = self.hits.iter().find_map(|(r, t)| match t {
                Target::Tab(k) if x >= r.x && x < r.right() => Some(*k),
                _ => None,
            });
            if let Some(to) = over.filter(|to| *to != from && *to < self.docs.len()) {
                let doc = self.docs.remove(from);
                self.docs.insert(to, doc);
                self.active = to;
                self.tab_drag = Some((to, press_x, true));
                // Keep the hit map consistent until the next paint.
                for (_, t) in &mut self.hits {
                    match t {
                        Target::Tab(k) | Target::TabClose(k) if *k == from => *k = to,
                        Target::Tab(k) | Target::TabClose(k) if *k == to => *k = from,
                        _ => {}
                    }
                }
                self.schedule_persist(host);
            }
            host.invalidate();
            return;
        }
        if self.selecting {
            let i = self.active;
            let (gfx, theme) = (&self.gfx, &self.theme);
            self.docs[i].editor.mouse_drag(gfx, theme, x, y);
            host.invalidate();
            return;
        }
        let target = self.target_at(x, y);
        if let Some(menu) = &mut self.menu {
            let hover = match target {
                Some(Target::MenuItem(i)) => Some(i),
                _ => menu.hover.filter(|_| matches!(target, Some(Target::MenuPanel))),
            };
            if hover != menu.hover {
                menu.hover = hover;
                host.invalidate();
            }
            // Sliding across the menu bar switches menus.
            if let (MenuKind::Bar(cur), Some(Target::MenuBar(b))) = (menu.kind, target) {
                if cur != b {
                    self.open_bar_menu(b);
                    host.invalidate();
                }
            }
        }
        if let Some(Target::PaletteItem(idx)) = target {
            if let Some(p) = &mut self.palette {
                if let Some(pos) = p.items.iter().position(|i| *i == idx) {
                    if p.selected != pos {
                        p.selected = pos;
                        host.invalidate();
                    }
                }
            }
        }
        let gutter_change = target == Some(Target::Editor) && {
            let ed = &self.docs[self.active].editor;
            let in_gutter = x < ed.view.text_x;
            in_gutter != ed.view.hover_gutter || ed.view.track.contains(x, y) != ed.view.hover_thumb
        };
        if target != self.hover || gutter_change {
            self.hover = target;
            host.invalidate();
        }
    }

    fn on_mouse_up(&mut self, host: &mut Host) {
        if self.divider_drag || self.tab_drag.is_some() {
            self.divider_drag = false;
            self.tab_drag = None;
            host.release_capture();
            host.invalidate();
        }
        if self.selecting {
            self.selecting = false;
            self.docs[self.active].editor.mouse_up();
            host.release_capture();
            host.kill_timer(TIMER_DRAG);
            host.invalidate();
        }
    }

    fn on_wheel(&mut self, host: &mut Host, x: f32, y: f32, dx: f32, dy: f32, mods: Mods) {
        let target = self.target_at(x, y);
        if self.palette.is_some() {
            if let Some(p) = &mut self.palette {
                let n = p.items.len();
                if dy < 0.0 {
                    p.selected = (p.selected + 3).min(n.saturating_sub(1));
                } else {
                    p.selected = p.selected.saturating_sub(3);
                }
            }
            host.invalidate();
            return;
        }
        match target {
            Some(Target::Tab(_) | Target::TabClose(_) | Target::NewTab) => {
                self.tab_scroll = (self.tab_scroll - (dy + dx) * 60.0).max(0.0);
            }
            Some(Target::OtherPane) if !mods.ctrl => {
                self.with_other_pane(|ed, gfx, theme| {
                    if mods.shift || dx != 0.0 {
                        let d = if dx != 0.0 { dx } else { -dy };
                        ed.scroll_x_by(gfx, d * gfx.adv * 8.0);
                    } else {
                        ed.scroll_by(gfx, theme, -dy * 3.0 * gfx.line_h);
                    }
                });
            }
            _ => {
                if mods.ctrl && dy != 0.0 {
                    self.exec(host, if dy > 0.0 { Command::ZoomIn } else { Command::ZoomOut });
                    return;
                }
                self.layout_editor();
                let i = self.active;
                let (gfx, theme) = (&self.gfx, &self.theme);
                let ed = &mut self.docs[i].editor;
                if mods.shift || dx != 0.0 {
                    let d = if dx != 0.0 { dx } else { -dy };
                    ed.scroll_x_by(gfx, d * gfx.adv * 8.0);
                } else {
                    ed.scroll_by(gfx, theme, -dy * 3.0 * gfx.line_h);
                }
            }
        }
        host.invalidate();
    }
}

impl Handler for App {
    fn event(&mut self, host: &mut Host, ev: Event) -> bool {
        let result = self.event_inner(host, ev);
        self.fix_split();
        result
    }

    fn paint(&mut self, host: &mut Host) {
        self.fix_split();
        self.paint_frame(host);
    }

    fn hit(&self, x: f32, y: f32) -> Hit {
        self.hit_test(x, y)
    }

    fn cursor(&self, x: f32, y: f32) -> Cursor {
        self.cursor_at(x, y)
    }

    fn ime_rect(&mut self) -> Option<Rect> {
        self.ime()
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

impl App {
    fn event_inner(&mut self, host: &mut Host, ev: Event) -> bool {
        match ev {
            Event::Key { vk, mods } => return self.on_key(host, vk, mods),
            Event::Char(c) => self.on_char(host, c),
            Event::MouseDown { x, y, button, mods, clicks } => self.on_mouse_down(host, x, y, button, mods, clicks),
            Event::MouseUp { .. } => self.on_mouse_up(host),
            Event::MouseMove { x, y, .. } => self.on_mouse_move(host, x, y),
            Event::MouseLeave => {
                if !self.selecting {
                    self.mouse = None;
                    self.hover = None;
                    host.invalidate();
                }
            }
            Event::Wheel { x, y, dx, dy, mods } => self.on_wheel(host, x, y, dx, dy, mods),
            Event::Resize { w, h, pw, ph } => {
                self.size = (w, h);
                self.gfx.resize(pw, ph);
            }
            Event::Dpi(dpi) => {
                self.gfx.set_dpi(dpi);
                self.invalidate_views();
            }
            Event::Timer(TIMER_BLINK) => {
                if self.focused {
                    self.caret_on = !self.caret_on;
                    host.invalidate();
                } else {
                    host.kill_timer(TIMER_BLINK);
                }
            }
            Event::Timer(TIMER_PERSIST) => {
                host.kill_timer(TIMER_PERSIST);
                self.persist();
            }
            Event::Timer(TIMER_DRAG) => {
                if let Some((x, y)) = self.mouse {
                    if self.selecting && !self.editor_rect().contains(x, y) {
                        let i = self.active;
                        let (gfx, theme) = (&self.gfx, &self.theme);
                        self.docs[i].editor.mouse_drag(gfx, theme, x, y);
                        host.invalidate();
                    }
                }
            }
            Event::Timer(TIMER_STATUS) => {
                host.kill_timer(TIMER_STATUS);
                self.status = None;
                host.invalidate();
            }
            Event::Timer(_) => {}
            Event::Focus(focused) => {
                if focused && !self.focused {
                    self.check_external_changes();
                }
                self.focused = focused;
                self.caret_on = true;
                if focused {
                    host.set_timer(TIMER_BLINK, 530);
                }
                host.invalidate();
            }
            Event::Files(paths) => {
                for p in &paths {
                    self.open_path(p);
                }
                self.schedule_persist(host);
                host.invalidate();
            }
            Event::CloseRequested => {
                let close = self.on_close_requested();
                host.invalidate();
                return close;
            }
            Event::SessionEnding => self.persist_now(),
        }
        true
    }

    fn paint_frame(&mut self, host: &mut Host) {
        if !self.gfx.begin() {
            return;
        }
        self.hits.clear();
        let (w, h) = self.size;
        self.gfx.clear(self.theme.editor_bg);

        // Title bar + tabs.
        self.paint_title(host);
        if !self.first_frame {
            crate::prof("first frame: title painted");
        }

        // Editor.
        let er = self.editor_rect();
        let i = self.active;
        self.docs[i].editor.layout_view(&self.gfx, er);
        if self.find.open {
            self.run_search();
        }
        let opts = PaintOpts {
            focused: self.focused && self.focus == Focus::Editor && self.prompt.is_none(),
            caret_on: self.caret_on,
            show_whitespace: self.settings.show_whitespace,
            mouse: self.mouse,
        };
        if !self.first_frame {
            crate::prof("first frame: editor laid out");
        }
        self.docs[i].editor.paint(&self.gfx, &self.theme, &opts);
        if !self.first_frame {
            crate::prof("first frame: editor painted");
        }
        self.hits.push((er, Target::Editor));
        self.paint_other_pane();

        if self.find.open {
            self.paint_find_bar(Rect::new(0.0, TITLE_H, w, self.find_height()));
        }
        self.paint_status(Rect::new(0.0, h - STATUS_H, w, STATUS_H));
        self.paint_overlays();

        // 1px window border (Win11 DWM border colors don't apply to a
        // client-drawn frame). Hidden when maximized.
        if !host.is_maximized() {
            let c = if host.active { self.theme.window_border } else { self.theme.window_border_inactive };
            self.gfx.outline(Rect::new(0.0, 0.0, w, h), c);
        }

        let frame_start = std::time::Instant::now();
        let presented = self.gfx.end();
        if std::env::var_os("NOTEPAD_PROFILE").is_some() {
            crate::prof(&format!("frame end+present {:.1}ms", frame_start.elapsed().as_secs_f32() * 1000.0));
        }
        if !presented {
            host.invalidate();
        }

        // Keep the OS title (taskbar, Alt+Tab) in sync.
        let doc = &self.docs[self.active];
        let title = format!("{}{} — notepad-rs", if doc.is_dirty() { "● " } else { "" }, doc.title());
        if title != self.title_cache {
            host.set_title(&title);
            self.title_cache = title;
        }
        if !self.first_frame {
            self.first_frame = true;
            crate::prof("first frame presented");
        }
    }

    fn hit_test(&self, x: f32, y: f32) -> Hit {
        if self.prompt.is_some() {
            return Hit::Client;
        }
        match self.target_at(x, y) {
            Some(Target::Caption) => Hit::Caption,
            Some(Target::Min) => Hit::Min,
            Some(Target::Max) => Hit::Max,
            Some(Target::Close) => Hit::Close,
            None if y < TITLE_H => Hit::Caption,
            _ => Hit::Client,
        }
    }

    fn cursor_at(&self, x: f32, y: f32) -> Cursor {
        match self.target_at(x, y) {
            Some(Target::Editor) => match self.docs[self.active].editor.zone_at(x, y) {
                Zone::Text => Cursor::IBeam,
                _ => Cursor::Arrow,
            },
            Some(Target::FindInput | Target::ReplaceInput | Target::PaletteInput | Target::GotoInput | Target::OtherPane) => Cursor::IBeam,
            Some(Target::Divider) => Cursor::SizeWE,
            _ => Cursor::Arrow,
        }
    }

    fn ime(&mut self) -> Option<Rect> {
        if self.focus != Focus::Editor {
            return None;
        }
        let i = self.active;
        let (gfx, theme) = (&self.gfx, &self.theme);
        self.docs[i].editor.caret_rect(gfx, theme)
    }
}
