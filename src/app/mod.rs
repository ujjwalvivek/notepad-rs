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
mod command_bar;
mod input;
mod folder;
mod markdown;
mod motion;
mod acp;
mod agent;
mod git;
mod git_page;
mod overlays;
mod picker;
mod terminal;
mod welcome;

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::HWND;

use crate::editor::view::{PaintOpts, Zone};
use crate::gfx::{Gfx, Rect};
use crate::platform::window::{self, Cursor, Event, Handler, Hit, Host};
use crate::platform::clipboard;
use crate::text::buffer::Selection;
use crate::text::encoding::{Encoding, Eol};
use crate::text::search::SearchOptions;
use crate::text::syntax;
use crate::ui::input::TextInput;
use crate::ui::theme::Theme;
use commands::Command;
use document::Document;
use session::{Session, Settings, TabState};

/// Canvas bands (same color as the text, no borders).
pub const HEADER_H: f32 = 36.0;
pub const FOOTER_H: f32 = 36.0;
/// Open-files rail width.
pub const RAIL_W: f32 = 252.0;

const TIMER_BLINK: usize = 1;
const TIMER_PERSIST: usize = 2;
const TIMER_DRAG: usize = 3;
const TIMER_STATUS: usize = 4;
const TIMER_RAIL: usize = 5;
const TIMER_RAIL_DWELL: usize = 6;
const TIMER_ANIM: usize = 7;
const TIMER_JOB: usize = 8;
const TIMER_FOLLOW: usize = 9;
const TIMER_GIT: usize = 10;

/// Results from background threads, drained on `Event::Wake`.
pub enum Bg {
    /// Replace Windows Notepad finished: (turning on, result).
    Notepad(bool, crate::platform::notepad::Outcome),
    GitBase { doc: u64, base: Option<std::sync::Arc<Vec<u64>>> },
    GitMarks { doc: u64, version: u64, marks: Vec<(usize, crate::text::diff::Mark)> },
    Git(git::Reply),
    Agent(acp::AgentMsg),
    TreeStatus { folder: PathBuf, entries: Vec<(PathBuf, char)> },
    /// Output / exit from a terminal session.
    Term { id: u64, ev: crate::term::pty::PtyEvent },
}

/// Brand mark (raw premultiplied BGRA, 128 px): rail header + welcome page.
pub(crate) static BRAND: &[u8] = include_bytes!("../../assets/brand/icon-128.bgra");
/// Pointer within this many DIPs of the left edge reveals the rail.
pub const RAIL_EDGE: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StatusItem {
    Position,
    Language,
    Indent,
    Encoding,
    Eol,
    Zoom,
    /// Live tail on / off.
    Follow,
    /// Git branch (opens source control).
    Branch,
    /// Agent running in the background (opens its page).
    Agent,
    /// Terminal sessions running in the background (opens the page).
    Terminal,
    /// Informational (lines, size, read-only): not clickable.
    Info,
}

/// Something clickable, recorded during paint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    /// Terminal page: body, session chip / its close, new, close page,
    /// back to live output, working folder.
    TermPage,
    TermTab(usize),
    TermTabClose(usize),
    TermNew,
    TermMore,
    TermClose,
    TermLive,
    TermCwd,
    /// "Terminal here" on a folder row of the rail tree.
    TreeTerminal(usize),
    MenuBar(usize),
    /// A file row in the rail.
    Tab(usize),
    TabClose(usize),
    NewTab,
    Crumb,
    /// Close one split pane (true = the unfocused one).
    PaneClose(bool),
    /// The split pair's unsplit button in the rail.
    Unsplit,
    WelcomeAction(usize),
    /// Rail section header (0 = open files, 1 = folder): collapse toggle.
    RailSection(u8),
    CloseFolder,
    RailOpenFolder,
    RailFilter,
    /// Header eye chip (markdown preview).
    PreviewToggle,
    TreeRow(usize),
    /// The markdown preview pane, and its close button.
    Preview,
    PreviewClose,
    /// A link in the markdown preview (index into `preview_links`).
    PreviewLink(usize),
    // Agent page.
    AgentPage,
    AgentInput,
    AgentSend,
    AgentContext,
    AgentClose,
    AgentNew,
    AgentSwitch,
    AgentOption(usize, usize),
    AgentAuth(usize),
    AgentLink(usize),
    AgentDiff(usize, usize),
    AgentEdit(usize),
    AgentKeep(usize),
    AgentKeepAll,
    AgentRevert(usize),
    AgentReviewClose,
    AgentPopup(usize),
    AgentChipRemove(usize),
    AgentAttach,
    AgentSlash,
    AgentCommand(usize),
    AgentCopy(usize),
    AgentCopyCode(usize, usize),
    AgentToggle(usize),
    AgentPicker(usize),
    AgentThread(usize),
    AgentThreadClose(usize),
    AgentPast(usize),
    AgentPastToggle,
    AgentPastMore,
    AgentPastDelete(usize),
    AgentThreadDelete(usize),
    AgentThreadsMore,
    AgentMenuItem(usize),
    AgentSelToggle,
    AgentGroup(usize),
    AgentCommandsToggle,
    // Source control page.
    GitPage,
    GitRow(usize),
    GitStage(usize),
    GitStageAll(bool),
    GitMessage,
    GitCommit,
    GitPull,
    GitPush,
    GitRefresh,
    GitBranch,
    GitBranchInput,
    GitBranchItem(usize),
    GitBranchCreate,
    GitOpenFile,
    GitClose,
    GitDiff,
    GitTab(bool),
    GitCommitRow(usize),
    GitCommitBack,
    // In-editor file picker.
    PickerPage,
    PickerRow(usize),
    PickerPlace(usize),
    PickerCrumb(usize),
    PickerUp,
    PickerBack,
    PickerInput,
    PickerConfirm,
    PickerCancel,
    CmdPill,
    RailPanel,
    RailPin,
    RailRecent(usize),
    FindPanel,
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
    BarInput,
    BarItem(usize),
    BarPanel,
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
    Bar,
    /// The rail's filter box.
    RailFilter,
    /// The in-editor file / folder picker.
    Picker,
    /// The source control page.
    Git,
    /// The agent page.
    Agent,
    /// The terminal page.
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MenuKind {
    Bar(usize),
    Status(StatusItem),
    Tab(usize),
    Editor,
    /// Terminal sessions that don't fit in the header.
    TermMore,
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PromptKind {
    CloseTab(u64),
    CloseWindow,
    Notepad,
    Explorer,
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
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DropTarget {
    Focused,
    Other,
    NewSplit,
}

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
    pub bar: Option<command_bar::CommandBar>,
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
    /// Rail: pinned (docked) is a setting; `rail_open` is the hover overlay.
    pub rail_pinned: bool,
    pub rail_open: bool,
    rail_scroll: f32,
    /// Alt pressed alone: show the classic menu strip.
    alt_menu: bool,
    /// Pointer is resting at the left edge (rail reveal pending).
    rail_dwell: bool,
    /// Most recently used doc ids (command bar order).
    mru: Vec<u64>,
    motion: motion::Motion,
    /// Caret / scroll of recently closed files.
    positions: Vec<(PathBuf, usize, usize)>,
    /// Rail's Folder view.
    pub folder: Option<folder::FolderTree>,
    pub open_collapsed: bool,
    pub folder_collapsed: bool,
    /// Find-in-folder running in the background.
    folder_search: Option<std::sync::mpsc::Receiver<folder::SearchDone>>,
    /// Markdown preview beside a .md file.
    pub md_preview: bool,
    preview_ratio: f32,
    md_cache: Option<markdown::Cache>,
    /// Folder rows as last painted (hit targets index into this).
    /// Visible tree rows only, starting at row `tree_first`.
    tree_rows: Vec<folder::TreeRow>,
    tree_first: usize,
    tree_scroll: f32,
    pub rail_filter: TextInput,
    preview_links: Vec<String>,
    picker: Option<picker::Picker>,
    /// The other pane's sticky shelf span (x0, x1), if it shows one.
    other_shelf: Option<(f32, f32)>,
    bg_tx: std::sync::mpsc::Sender<Bg>,
    bg_rx: std::sync::mpsc::Receiver<Bg>,
    waker: window::Waker,
    git: Option<git_page::GitPage>,
    agent: Option<agent::AgentPage>,
    /// Other threads, running on in the background.
    agent_bg: Vec<agent::AgentPage>,
    agent_open: bool,
    term: terminal::TermPage,
    term_open: bool,
    agent_threads_all: bool,
    agent_past_limit: usize,
    agent_gen: u64,
    /// Git status letters for the rail: (folder, file -> letter, changed dirs).
    tree_git: Option<(PathBuf, std::collections::HashMap<PathBuf, char>, std::collections::HashSet<PathBuf>)>,
    tree_git_stale: bool,
    tree_git_busy: bool,
    /// When the last marker diff started (debounce while typing).
    git_marks_at: std::time::Instant,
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
        // First run = no settings file yet (Settings::load creates it).
        let first_run = !session::settings_path().exists();
        let settings = Settings::load();
        let theme = settings.theme.theme();
        let (bg_tx, bg_rx) = std::sync::mpsc::channel();
        let gfx = Gfx::new(hwnd, dpi, settings.font_size).expect("Direct2D init");
        crate::prof("gfx ready");
        window::set_border_color(hwnd, settings.theme.border_hex(), settings.theme.is_dark());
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
            bar: None,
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
            rail_pinned: false,
            rail_open: false,
            rail_scroll: 0.0,
            alt_menu: false,
            rail_dwell: false,
            mru: Vec::new(),
            motion: motion::Motion::default(),
            positions: Vec::new(),
            folder: None,
            open_collapsed: false,
            folder_collapsed: false,
            folder_search: None,
            md_preview: false,
            preview_ratio: 0.5,
            md_cache: None,
            tree_rows: Vec::new(),
            tree_first: 0,
            tree_scroll: 0.0,
            rail_filter: TextInput::new("Filter files"),
            preview_links: Vec::new(),
            picker: None,
            other_shelf: None,
            bg_tx,
            bg_rx,
            waker: window::Waker::new(hwnd),
            git: None,
            agent: None,
            agent_bg: Vec::new(),
            agent_open: false,
            term: Default::default(),
            term_open: false,
            agent_threads_all: false,
            agent_past_limit: 8,
            agent_gen: 0,
            tree_git: None,
            tree_git_stale: true,
            tree_git_busy: false,
            git_marks_at: std::time::Instant::now(),
            title_cache: String::new(),
            first_frame: false,
            hwnd,
            selecting: false,
            split: None,
            tab_drag: None,
            divider_drag: false,
        };
        app.rail_pinned = app.settings.rail_pinned;
        app.apply_theme_border();
        app.restore(cli);
        if first_run {
            if cli.is_empty() {
                app.open_welcome();
            }
            app.settings.save();
        }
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
        window::set_border_color(self.hwnd, self.settings.theme.border_hex(), self.settings.theme.is_dark());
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
        // Opening a file shows it: the terminal page steps aside.
        self.close_terminal();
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
            Ok(mut doc) => {
                if let Some((_, caret, scroll)) = self.positions.iter().find(|(p, _, _)| same_file(p, path)) {
                    let len = doc.editor.buffer.len_chars();
                    doc.editor.set_caret((*caret).min(len));
                    doc.editor.scroll.line = (*scroll).min(doc.editor.buffer.len_lines().saturating_sub(1));
                }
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

    /// Drain background results (git, diffs) after `Event::Wake`.
    fn drain_bg(&mut self, host: &mut Host) {
        let mut other = false;
        while let Ok(msg) = self.bg_rx.try_recv() {
            if let Bg::Term { id, ev } = msg {
                self.term_event(id, ev);
                continue;
            }
            other = true;
            match msg {
                Bg::GitBase { doc, base } => {
                    if let Some(d) = self.docs.iter_mut().find(|d| d.id == doc) {
                        if base.is_none() {
                            d.editor.git_marks.clear();
                        }
                        d.git_base = base;
                        d.git_marks_version = u64::MAX;
                        d.git_pending = false;
                    }
                }
                Bg::GitMarks { doc, version, marks } => {
                    if let Some(d) = self.docs.iter_mut().find(|d| d.id == doc) {
                        d.git_pending = false;
                        if d.editor.buffer.version() == version {
                            d.editor.git_marks = marks;
                            d.git_marks_version = version;
                        }
                    }
                }
                Bg::Git(reply) => self.git_reply(reply),
                Bg::Agent(msg) => self.agent_msg(msg),
                Bg::TreeStatus { folder, entries } => {
                    self.tree_git_busy = false;
                    let mut files = std::collections::HashMap::new();
                    let mut dirs = std::collections::HashSet::new();
                    for (p, c) in entries {
                        let mut d = p.parent();
                        while let Some(dir) = d {
                            if !dir.starts_with(&folder) || !dirs.insert(dir.to_path_buf()) {
                                break;
                            }
                            d = dir.parent();
                        }
                        files.insert(p, c);
                    }
                    self.tree_git = Some((folder, files, dirs));
                }
                Bg::Notepad(on, outcome) => {
                    use crate::platform::notepad::Outcome;
                    self.set_status(match outcome {
                        Outcome::Done if on => "Notepad now opens notepad-rs".into(),
                        Outcome::Done => "Windows Notepad restored".into(),
                        Outcome::Declined => "Nothing changed: administrator approval was declined".into(),
                        Outcome::Failed(e) => format!("Couldn't change it: {e}"),
                    });
                    host.set_timer(TIMER_STATUS, 4000);
                }
                Bg::Term { .. } => {}
            }
        }
        if other {
            self.update_git(host);
        }
        host.invalidate();
    }

    /// Keep change markers of the visible documents current: fetch the
    /// HEAD version once per file, re-diff after edits (debounced).
    fn update_git(&mut self, host: &mut Host) {
        // Rail: one `git status` for the open folder when something moved.
        if let Some(root) = self.folder.as_ref().map(|f| f.root.clone()) {
            let other_root = self.tree_git.as_ref().map(|t| t.0 != root).unwrap_or(true);
            if (self.tree_git_stale || other_root) && !self.tree_git_busy {
                self.tree_git_stale = false;
                self.tree_git_busy = true;
                git::fetch_tree_status(root, self.bg_tx.clone(), self.waker);
            }
        }
        let mut visible = vec![self.active];
        if let Some(sp) = &self.split {
            if let Some(oi) = self.docs.iter().position(|d| d.id == sp.other) {
                visible.push(oi);
            }
        }
        for i in visible {
            let d = &mut self.docs[i];
            let Some(path) = d.path.clone() else { continue };
            if !d.git_requested {
                d.git_requested = true;
                d.git_branch = git::find_repo(&path).and_then(|r| git::branch_name(&r).map(|b| (r, b)));
                if d.git_branch.is_some() {
                    git::fetch_base(d.id, path, self.bg_tx.clone(), self.waker);
                } else {
                    d.git_base = None;
                    d.editor.git_marks.clear();
                }
                continue;
            }
            let Some(base) = d.git_base.clone() else { continue };
            let version = d.editor.buffer.version();
            if version == d.git_marks_version || d.git_pending || d.editor.buffer.rope.len_bytes() > 8 * 1024 * 1024 {
                continue;
            }
            if self.git_marks_at.elapsed() < std::time::Duration::from_millis(150) {
                host.set_timer(TIMER_GIT, 160);
                continue;
            }
            d.git_pending = true;
            self.git_marks_at = std::time::Instant::now();
            git::compute_marks(d.id, version, base, d.editor.buffer.rope.clone(), self.bg_tx.clone(), self.waker);
        }
    }

    /// Open `path`, or `path:line[:col]` and land on that line.
    pub(super) fn open_target(&mut self, target: &Path) -> bool {
        let (path, line, col) = crate::text::indent::split_target(&target.to_string_lossy());
        if !self.open_path(&path) {
            return false;
        }
        if let Some(line) = line {
            self.goto(line, col.unwrap_or(1));
        }
        true
    }

    /// Caret to a 1-based line / column of the active document.
    pub(super) fn goto(&mut self, line: usize, col: usize) {
        let ed = &mut self.docs[self.active].editor;
        let line = line.max(1).min(ed.buffer.len_lines()) - 1;
        let pos = ed.buffer.rope.line_to_char(line) + (col.max(1) - 1).min(ed.buffer.line_len(line));
        ed.set_caret(pos);
        if ed.view.rect.h > 0.0 {
            self.reveal(true);
        } else {
            // Not laid out yet (startup): put the line a little below the top.
            ed.scroll.line = line.saturating_sub(8);
        }
    }

    fn restore(&mut self, cli: &[PathBuf]) {
        let session = Session::load();
        self.positions = session.positions.clone();
        self.folder = session.folder.clone().filter(|f| f.is_dir()).map(folder::FolderTree::new);
        if self.settings.restore_session {
            for tab in &session.tabs {
                self.restore_tab(tab);
            }
            if !self.docs.is_empty() {
                self.active = session.active.min(self.docs.len() - 1);
            }
        }
        for path in cli {
            self.open_target(path);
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
            if doc.read_only() || (doc.path.is_none() && !dirty) {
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
                if doc.read_only() || (doc.path.is_none() && !doc.is_dirty()) {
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
        let session = Session {
            active: active_path_index,
            tabs,
            window,
            folder: self.folder.as_ref().map(|f| f.root.clone()),
            positions: self.positions.clone(),
        };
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
                self.tree_git_stale = true;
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
    /// Save As: the in-editor picker. `then` runs after a successful save
    /// (e.g. close the tab).
    fn save_as(&mut self, _host: &Host, i: usize, then: Option<fn(&mut App, &mut Host, u64)>) {
        let doc = &self.docs[i];
        let id = doc.id;
        let name = match &doc.path {
            Some(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            None => {
                // Suggest the first line as the file name, like Notepad.
                let first = doc.editor.buffer.line_text(0);
                let clean: String = first.chars().filter(|c| c.is_alphanumeric() || " -_".contains(*c)).take(40).collect();
                let stem = if clean.trim().is_empty() { format!("Untitled-{}", doc.untitled) } else { clean.trim().to_string() };
                format!("{stem}.txt")
            }
        };
        self.open_picker(picker::PickMode::SaveAs(id, then), &name);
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
            self.remember_position(&p, doc.editor.primary_sel().head, doc.editor.scroll.line);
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
            (PromptKind::Notepad, l) => self.set_notepad(l != "Restore Notepad"),
            (PromptKind::Explorer, l) => {
                let on = l != "Remove";
                self.set_status(match crate::platform::explorer::set(on) {
                    Ok(()) if on => "Added. To make it the default: Windows Settings > Apps > Default apps".into(),
                    Ok(()) => "Removed from File Explorer".into(),
                    Err(e) => format!("Couldn't change it: {e}"),
                });
                host.set_timer(TIMER_STATUS, 5000);
            }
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

    fn ask_replace_notepad(&mut self) {
        use crate::platform::notepad::{self, Redirect};
        let name = |p: &std::path::Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (title, message, buttons) = match notepad::status() {
            Redirect::Here => (
                "Restore Windows Notepad?",
                "Notepad opens notepad-rs now. Restoring makes it open Windows Notepad again. Windows will ask for administrator approval.".to_string(),
                vec!["Restore Notepad", "Cancel"],
            ),
            Redirect::OtherCopy(p) => (
                "Notepad opens another copy of notepad-rs",
                format!("{}\nWindows will ask for administrator approval.", p.display()),
                vec!["Use This Copy", "Restore Notepad", "Cancel"],
            ),
            Redirect::OtherApp(p) => (
                "Replace Windows Notepad?",
                format!("Notepad opens {} now; it will open this copy of notepad-rs instead. Restore it before you move or delete this exe. Windows will ask for administrator approval.", name(&p)),
                vec!["Replace", "Cancel"],
            ),
            Redirect::Off => (
                "Replace Windows Notepad?",
                "Anything that starts Notepad will open this copy of notepad-rs. Restore it before you move or delete this exe. Windows will ask for administrator approval.".to_string(),
                vec!["Replace", "Cancel"],
            ),
        };
        self.prompt = Some(Prompt { kind: PromptKind::Notepad, title: title.into(), message, buttons, default: 0 });
    }

    fn ask_explorer(&mut self) {
        use crate::platform::explorer::{self, State};
        let (title, message, buttons) = match explorer::status() {
            State::Off => (
                "Add notepad-rs to File Explorer?",
                "Adds \u{201c}Open with notepad-rs\u{201d} to the right-click menu and offers notepad-rs for text and code files. Your default apps stay as they are. Remove it here before you move or delete this exe.".to_string(),
                vec!["Add", "Cancel"],
            ),
            State::Here => (
                "Remove notepad-rs from File Explorer?",
                "Takes \u{201c}Open with notepad-rs\u{201d} off the right-click menu and notepad-rs out of Default apps.".to_string(),
                vec!["Remove", "Cancel"],
            ),
            State::OtherCopy(p) => (
                "File Explorer opens another copy of notepad-rs",
                p.display().to_string(),
                vec!["Use This Copy", "Remove", "Cancel"],
            ),
        };
        self.prompt = Some(Prompt { kind: PromptKind::Explorer, title: title.into(), message, buttons, default: 0 });
    }

    /// The administrator prompt blocks, so it runs off the UI thread.
    fn set_notepad(&mut self, on: bool) {
        let (tx, waker, owner) = (self.bg_tx.clone(), self.waker, self.hwnd.0 as isize);
        std::thread::spawn(move || {
            let _ = tx.send(Bg::Notepad(on, crate::platform::notepad::set_elevated(owner, on)));
            waker.wake();
        });
    }

    fn on_close_requested(&mut self) -> bool {
        if self.settings.restore_session {
            self.persist_now();
            self.agent = None; // ends the agent's process tree
            self.agent_bg.clear();
            return true;
        }
        let dirty = self.docs.iter().filter(|d| d.is_dirty()).count();
        if dirty == 0 {
            self.persist_now();
            self.agent = None;
            self.agent_bg.clear();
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
        let theme_changed = new.theme != self.settings.theme;
        self.settings = new;
        if font_changed {
            let _ = self.gfx.set_mono_size(self.settings.font_size);
            self.invalidate_views();
        }
        if theme_changed {
            self.theme = self.settings.theme.theme();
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

    pub(super) fn check_external_changes(&mut self) {
        if let Some(tree) = &mut self.folder {
            tree.refresh();
        }
        // Commits / branch switches made elsewhere: refresh git state.
        for d in &mut self.docs {
            d.git_requested = false;
        }
        self.tree_git_stale = true;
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

    /// The text canvas: between the header and footer bands, right of a
    /// pinned rail.
    pub(super) fn content_rect(&self) -> Rect {
        let x = if self.rail_pinned { RAIL_W } else { 0.0 };
        Rect::new(x, HEADER_H, (self.size.0 - x).max(0.0), (self.size.1 - HEADER_H - FOOTER_H).max(0.0))
    }

    pub(super) fn rail_visible(&self) -> bool {
        self.rail_pinned || self.rail_open
    }

    /// Advance tweens toward the current UI state; apply smooth scroll.
    fn step_motion(&mut self) {
        if self.focus == Focus::RailFilter && !self.rail_visible() {
            self.focus = Focus::Editor;
        }
        use motion::{OVERLAY_SECS, RAIL_SECS};
        let m = &mut self.motion;
        if self.rail_pinned {
            m.rail.set(1.0);
        } else {
            m.rail.to(if self.rail_open { 1.0 } else { 0.0 }, RAIL_SECS);
        }
        let bar_open = self.bar.is_some();
        if bar_open && !m.bar_was_open {
            m.bar.restart(0.0, 1.0, OVERLAY_SECS);
        } else if !bar_open {
            m.bar.set(0.0);
        }
        m.bar_was_open = bar_open;
        let menu_open = self.menu.is_some();
        if menu_open && !m.menu_was_open {
            m.menu.restart(0.0, 1.0, 0.09);
        } else if !menu_open {
            m.menu.set(0.0);
        }
        m.menu_was_open = menu_open;
        if self.find.open {
            m.find.to(1.0, OVERLAY_SECS);
        } else {
            m.find.set(0.0);
        }
        let dropping = matches!(self.tab_drag, Some((_, _, true)));
        if dropping {
            m.drop.to(1.0, 0.12);
        } else {
            m.drop.set(0.0);
        }
        let step = m.scroll_step();
        if step != 0.0 {
            let i = self.active;
            let (gfx, theme) = (&self.gfx, &self.theme);
            self.docs[i].editor.scroll_by(gfx, theme, step);
        }
    }

    /// Folder find-in-folder searches: the open folder, else the active file's.
    pub(super) fn search_root(&self) -> Option<PathBuf> {
        self.folder.as_ref().map(|f| f.root.clone()).or_else(|| self.doc().path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)))
    }

    pub(super) fn start_folder_search(&mut self, host: &Host, query: String) {
        let Some(root) = self.search_root() else {
            self.set_status("Open a folder (or a file inside one) to search it".into());
            return;
        };
        self.set_status(format!("Searching {}…", root.display()));
        self.folder_search = Some(folder::search(root, query, self.find.opts.clone()));
        host.set_timer(TIMER_JOB, 60);
    }

    fn poll_folder_search(&mut self, host: &Host) {
        // The rail's file index shares this timer.
        if let Some(tree) = &mut self.folder {
            if tree.poll_index() {
                host.invalidate();
            }
        }
        if self.agent_popup_loading() {
            self.agent_refresh_popup();
            host.invalidate();
        }
        let indexing = self.folder.as_ref().is_some_and(|f| f.indexing()) || self.agent_popup_loading();
        let Some(rx) = &self.folder_search else {
            if !indexing {
                host.kill_timer(TIMER_JOB);
            }
            return;
        };
        let done = match rx.try_recv() {
            Ok(done) => done,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(_) => {
                self.folder_search = None;
                host.kill_timer(TIMER_JOB);
                return;
            }
        };
        self.folder_search = None;
        if !indexing {
            host.kill_timer(TIMER_JOB);
        }
        let (text, map) = folder::render(&done);
        let mut editor = crate::editor::Editor::new(&text, syntax::by_id("results").unwrap_or(syntax::plain()));
        editor.wrap = false;
        editor.update_search(&done.query, &self.find.opts);
        let label = format!("Search: {}", done.query);
        // One results tab, reused like Zed's project search.
        let i = match self.docs.iter().position(|d| d.results.is_some()) {
            Some(i) => i,
            None => {
                let id = self.new_id();
                self.docs.push(Document::untitled(id, 0, false));
                self.docs.len() - 1
            }
        };
        let doc = &mut self.docs[i];
        doc.editor = editor;
        doc.results = Some(map);
        doc.label = Some(label);
        self.active = i;
        self.focus = Focus::Editor;
        self.status = None;
        if done.hits.is_empty() {
            self.set_status("No matches in folder".into());
        }
        // Caret on the first result.
        if self.docs[i].editor.buffer.len_lines() > 3 {
            let pos = self.docs[i].editor.buffer.rope.line_to_char(3);
            self.docs[i].editor.set_caret(pos);
        }
        host.invalidate();
    }

    /// Results tab: open the match under the caret.
    pub(super) fn open_result(&mut self) -> bool {
        let doc = &self.docs[self.active];
        let Some(map) = &doc.results else { return false };
        let line = doc.editor.caret_line_col().0;
        let Some(Some((path, ln, col))) = map.get(line).cloned() else { return false };
        if !self.open_path(&path) {
            return true;
        }
        let ed = &mut self.docs[self.active].editor;
        let ln = ln.min(ed.buffer.len_lines().saturating_sub(1));
        let pos = ed.buffer.rope.line_to_char(ln) + col.min(ed.buffer.line_len(ln));
        ed.set_caret(pos);
        self.reveal(true);
        true
    }

    /// Follow a link clicked in the preview: local files open in the
    /// editor; web links open in the default browser.
    pub(super) fn open_link(&mut self, url: &str) {
        let url = url.trim();
        if url.is_empty() || url.starts_with('#') {
            return;
        }
        if ["http://", "https://", "mailto:"].iter().any(|p| url.starts_with(p)) {
            let _ = std::process::Command::new("explorer").arg(url).spawn();
            return;
        }
        let path_part = url.split(['#', '?']).next().unwrap_or("").replace("%20", " ").replace('/', "\\");
        let base = self.doc().path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
        let target = if Path::new(&path_part).is_absolute() { PathBuf::from(&path_part) } else { base.join(&path_part) };
        if target.is_file() {
            self.open_path(&target);
            self.focus = Focus::Editor;
        } else if target.is_dir() {
            let _ = std::process::Command::new("explorer").arg(&target).spawn();
        } else {
            self.set_status(format!("Not found: {}", target.display()));
        }
    }

    pub(super) fn preview_active(&self) -> bool {
        self.md_preview && self.split.is_none() && self.docs[self.active].editor.lang.id == "markdown"
    }

    fn paint_preview(&mut self, rect: Rect) {
        // Like the editor, the preview flows under the floating chips.
        let full = Rect::new(rect.x, rect.y - HEADER_H, rect.w, rect.h + HEADER_H + FOOTER_H);
        self.gfx.fill(full, self.theme.editor_bg);
        let i = self.active;
        let doc_id = self.docs[i].id;
        let version = self.docs[i].editor.buffer.version();
        let width = (rect.w - 56.0).max(80.0);
        let valid = self.md_cache.as_ref().map(|c| c.valid(&self.gfx, &self.theme, width, doc_id, version)).unwrap_or(false);
        if !valid {
            let text = self.docs[i].editor.buffer.rope.to_string();
            let base = self.docs[i].path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf));
            self.md_cache = Some(markdown::Cache::build(&self.gfx, &self.theme, &text, width, doc_id, version, base.as_deref()));
        }
        // Follow the editor's scroll position.
        let ed = &self.docs[i].editor;
        let span = ed.visible_line_count().saturating_sub(ed.viewport_rows(&self.gfx)).max(1);
        let frac = (ed.display_index(ed.scroll.line) as f32 / span as f32).clamp(0.0, 1.0);
        let cache = self.md_cache.as_ref().unwrap();
        let scroll = frac * (cache.total_height() - rect.h).max(0.0);
        let links = cache.paint(&self.gfx, &self.theme, full, scroll - HEADER_H);
        self.preview_links.clear();
        for (r, url) in links {
            self.hits.push((r, Target::PreviewLink(self.preview_links.len())));
            self.preview_links.push(url);
        }
    }

    /// Rail filter: open first match (open files, then folder files).
    pub(super) fn rail_filter_open(&mut self) {
        let q = self.rail_filter.text().to_lowercase();
        if q.is_empty() {
            return;
        }
        if let Some(i) = self.docs.iter().position(|d| d.title().to_lowercase().contains(&q)) {
            self.active = i;
        } else if let Some(row) = self.tree_rows.iter().find(|r| !r.is_dir).cloned() {
            self.open_path(&row.path);
        } else {
            return;
        }
        self.rail_filter.set("");
        self.focus = Focus::Editor;
        if !self.rail_pinned {
            self.rail_open = false;
        }
    }

    /// Remember where a closed file's caret was (reopen lands there).
    fn remember_position(&mut self, path: &Path, caret: usize, scroll: usize) {
        self.positions.retain(|(p, _, _)| !same_file(p, path));
        self.positions.insert(0, (path.to_path_buf(), caret, scroll));
        self.positions.truncate(session::MAX_POSITIONS);
    }

    /// Keep the most-recently-used order (command bar file list).
    fn touch_mru(&mut self) {
        let id = self.docs[self.active].id;
        self.mru.retain(|x| *x != id && self.docs.iter().any(|d| d.id == *x));
        self.mru.insert(0, id);
        for d in &self.docs {
            if !self.mru.contains(&d.id) {
                self.mru.push(d.id);
            }
        }
    }

    /// Show the rail briefly (tab switching while it's hidden).
    fn flash_rail(&mut self, host: &Host) {
        if !self.rail_pinned {
            self.rail_open = true;
            host.set_timer(TIMER_RAIL, 900);
        }
    }

    /// Close a split pane; the remaining pane keeps its file and view.
    fn close_pane(&mut self, other: bool) {
        if self.split.is_none() {
            return;
        }
        if !other {
            self.focus_other_pane();
            self.fix_split();
        }
        self.split = None;
    }

    /// Where a file dragged out of the rail would land.
    pub(super) fn drop_target(&self) -> Option<DropTarget> {
        let (mx, my) = self.mouse?;
        let content = self.content_rect();
        if !content.contains(mx, my) || mx < RAIL_W.max(content.x) && self.rail_visible() {
            return None;
        }
        match self.pane_rects() {
            (focused, Some(_)) if focused.contains(mx, my) => Some(DropTarget::Focused),
            (_, Some((other, _))) => Some(if other.contains(mx, my) { DropTarget::Other } else { DropTarget::Focused }),
            (_, None) => Some(DropTarget::NewSplit),
        }
    }

    /// Show `doc_index` in the other split pane (rail drag-to-split).
    fn open_in_other_pane(&mut self, doc_index: usize) {
        let id = self.docs[doc_index].id;
        match self.split.as_mut() {
            Some(sp) => {
                // A parked view belongs to the old other doc: drop it.
                sp.parked = None;
                sp.other = id;
            }
            None => self.split = Some(Split { other: id, parked: None, focus_right: false, ratio: 0.5 }),
        }
    }

    /// (focused pane, Some((other pane, divider hit area)) when split).
    fn pane_rects(&self) -> (Rect, Option<(Rect, Rect)>) {
        let a = self.content_rect();
        let ratio = match &self.split {
            Some(sp) => sp.ratio,
            None if self.preview_active() => self.preview_ratio,
            None => return (a, None),
        };
        let focus_right = self.split.as_ref().map(|s| s.focus_right).unwrap_or(false);
        let lw = (a.w * ratio).round().clamp(160.0_f32.min(a.w / 2.0), (a.w - 160.0).max(a.w / 2.0));
        let left = Rect::new(a.x, a.y, lw, a.h);
        let right = Rect::new(a.x + lw + 1.0, a.y, (a.w - lw - 1.0).max(0.0), a.h);
        let divider = Rect::new(a.x + lw - 3.0, a.y, 7.0, a.h);
        if focus_right { (right, Some((left, divider))) } else { (left, Some((right, divider))) }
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
        if self.preview_active() {
            self.hits.push((rect, Target::Preview));
            self.paint_preview(rect);
            self.gfx.fill(Rect::new(rect.x - 1.0, rect.y, 1.0, rect.h), self.theme.border);
            self.hits.push((divider, Target::Divider));
            return;
        }
        let opts = PaintOpts { focused: false, caret_on: false, show_whitespace: self.settings.show_whitespace, mouse: self.mouse };
        let mask = self.settings.mask_secrets;
        let mut shelf = None;
        let sticky = self.settings.sticky_scroll;
        let other_welcome = self.split.as_ref().and_then(|s| self.docs.iter().find(|d| d.id == s.other)).map(|d| d.welcome).unwrap_or(false);
        if other_welcome {
            self.paint_welcome(rect, false);
        } else {
            self.with_other_pane(|ed, gfx, theme| {
                ed.layout_view(gfx, rect);
                ed.view.bleed = (HEADER_H, FOOTER_H);
                ed.mask_secrets = mask;
                ed.sticky_scroll = sticky;
                ed.paint(gfx, theme, &opts);
                if !ed.view.sticky.is_empty() {
                    shelf = Some((rect.x, rect.right()));
                }
            });
        }
        self.other_shelf = shelf;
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
        // Generated pages (welcome, results) are read-only.
        if self.docs[i].read_only()
            && matches!(
                cmd,
                Save | SaveAs | Undo | Redo | Cut | Paste | Find | Replace | FindNext | FindPrev | GotoLine | ToggleComment
                    | DuplicateLine | DeleteLine | MoveLineUp | MoveLineDown | Indent | Outdent | UpperCase | LowerCase | TitleCase | SnakeCase | CamelCase | Base64Encode | Base64Decode | UrlEncode | UrlDecode
                    | TrimTrailing | SelectLine | SelectNextOccurrence | SelectAllOccurrences | AddCaretAbove | AddCaretBelow
                    | ToggleWrap | Fold | Unfold | FoldAll | UnfoldAll | ToggleBookmark | SetLanguage(_) | SetEol(_)
                    | SetEncoding(_) | SetIndent(..) | GotoSymbol | FormatJson | MinifyJson | InsertDateTime | ToggleFollow
            )
        {
            return;
        }
        let mut reveal = false;
        match cmd {
            NewTab => self.new_tab(),
            Open => self.open_picker(picker::PickMode::Open, ""),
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
            GotoLine => self.open_bar(":"),
            QuickOpen => self.open_bar(""),
            ToggleRail => {
                self.rail_pinned = !self.rail_pinned;
                self.rail_open = false;
                self.settings.rail_pinned = self.rail_pinned;
                self.settings.save();
            }
            ShowMenu => {
                self.alt_menu = true;
                self.open_bar_menu(0);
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
            TitleCase | SnakeCase | CamelCase | Base64Encode | Base64Decode | UrlEncode | UrlDecode => {
                use crate::text::transform as tf;
                let word = matches!(cmd, TitleCase | SnakeCase | CamelCase);
                let ok = self.doc_mut().editor.transform_selections(word, |s| match cmd {
                    TitleCase => Some(tf::title_case(s)),
                    SnakeCase => Some(tf::snake_case(s)),
                    CamelCase => Some(tf::camel_case(s)),
                    Base64Encode => Some(tf::base64_encode(s)),
                    Base64Decode => tf::base64_decode(s),
                    UrlEncode => Some(tf::url_encode(s)),
                    _ => tf::url_decode(s),
                });
                if !ok {
                    self.set_status(if cmd == Base64Decode { "Not valid Base64 text".into() } else { "Not valid URL-encoded text".into() });
                    host.set_timer(TIMER_STATUS, 1800);
                } else if !word && self.doc().editor.selected_chars() == 0 {
                    self.set_status("Select the text to encode or decode".into());
                    host.set_timer(TIMER_STATUS, 1800);
                }
            }
            TrimTrailing => self.doc_mut().editor.trim_trailing_whitespace(),
            SelectLine => {
                self.doc_mut().editor.select_lines();
                reveal = true;
            }
            TermSession(i) => {
                if i < self.term.sessions.len() {
                    self.term.active = i;
                    self.term.sessions[i].unseen = false;
                    self.focus = Focus::Terminal;
                }
            }
            ExpandSelection => {
                self.doc_mut().editor.expand_selection();
                reveal = true;
            }
            ShrinkSelection => {
                self.doc_mut().editor.shrink_selection();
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
            CommandPalette => self.open_bar(">"),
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
            ToggleTheme | SetTheme(_) => {
                self.settings.theme = match cmd {
                    SetTheme(name) => name,
                    _ => self.settings.theme.next(),
                };
                self.theme = self.settings.theme.theme();
                self.apply_theme_border();
                self.invalidate_views();
                self.settings.save();
            }
            ToggleSticky => {
                self.settings.sticky_scroll = !self.settings.sticky_scroll;
                self.settings.save();
            }
            GotoSymbol => self.open_bar("@"),
            SourceControl => self.toggle_git(),
            Terminal => self.toggle_terminal(),
            Agent => self.toggle_agent(),
            ToggleSecrets => {
                self.settings.mask_secrets = !self.settings.mask_secrets;
                self.settings.save();
                self.set_status(if self.settings.mask_secrets { "Secrets masked".into() } else { "Secrets shown".into() });
                host.set_timer(TIMER_STATUS, 1500);
            }
            ToggleFollow => {
                let d = &mut self.docs[i];
                if d.path.is_none() {
                    self.set_status("Save the file first to follow it".into());
                } else {
                    d.follow = !d.follow;
                    if d.follow {
                        d.follow_tick();
                        let end = d.editor.buffer.len_chars();
                        d.editor.set_caret(end);
                        reveal = true;
                        host.set_timer(TIMER_FOLLOW, 400);
                    }
                    let msg = if self.docs[i].follow { "Following: new lines appear at the end" } else { "Stopped following" };
                    self.set_status(msg.into());
                }
                host.set_timer(TIMER_STATUS, 2000);
            }
            FormatJson | MinifyJson => {
                let ed = &mut self.docs[i].editor;
                let sel = ed.primary_sel();
                let whole = sel.is_empty() || ed.sels.len() > 1;
                let range = if whole { 0..ed.buffer.len_chars() } else { sel.range() };
                let src = ed.buffer.slice_string(range.clone());
                let unit = ed.indent_unit();
                let indent = (cmd == FormatJson).then_some(unit.as_str());
                match crate::text::json::reformat(&src, indent) {
                    Ok(mut out) => {
                        if !src.ends_with('\n') {
                            out.truncate(out.trim_end_matches('\n').len());
                        } else if !out.ends_with('\n') {
                            out.push('\n');
                        }
                        ed.apply(vec![(range.clone(), out)], vec![Selection::caret(range.start)], crate::text::buffer::EditKind::Other);
                        if whole && ed.lang.id != "json" {
                            if let Some(lang) = syntax::by_id("json") {
                                ed.set_language(lang);
                            }
                        }
                        self.set_status(if cmd == FormatJson { "Formatted JSON".into() } else { "Minified JSON".into() });
                    }
                    Err(e) => {
                        let at = range.start + e.offset;
                        ed.set_caret(at.min(ed.buffer.len_chars()));
                        let line = ed.caret_line_col().0 + 1;
                        self.set_status(format!("Invalid JSON: {} (line {line})", e.message));
                    }
                }
                host.set_timer(TIMER_STATUS, 2500);
                reveal = true;
            }
            InsertDateTime => {
                let stamp = local_time_date();
                self.docs[i].editor.insert_text(&stamp);
                reveal = true;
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
                self.flash_rail(host);
            }
            ToggleRestoreSession => {
                self.settings.restore_session = !self.settings.restore_session;
                self.settings.save();
            }
            ToggleSplit => {
                self.md_preview = false;
                self.toggle_split();
            }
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
            About => self.open_welcome(),
            ReplaceNotepad => self.ask_replace_notepad(),
            ExplorerMenu => self.ask_explorer(),
            OpenFolder => self.open_picker(picker::PickMode::Folder, ""),
            FindInFolder => self.open_bar("#"),
            ToggleMarkdownPreview => {
                self.md_preview = !self.md_preview;
                if self.md_preview {
                    self.split = None;
                    if self.docs[i].editor.lang.id != "markdown" {
                        self.set_status("Markdown preview shows beside .md files".into());
                        host.set_timer(TIMER_STATUS, 2500);
                    }
                }
            }
            CopyPath => match self.doc().path.clone() {
                Some(p) => {
                    clipboard::set(self.hwnd, &p.display().to_string());
                    self.set_status("Path copied".into());
                    host.set_timer(TIMER_STATUS, 1500);
                }
                None => self.set_status("Not saved to a file yet".into()),
            },
            RevealInExplorer => {
                if let Some(p) = self.doc().path.clone() {
                    let _ = std::process::Command::new("explorer").arg(format!("/select,{}", p.display())).spawn();
                }
            }
            ReopenWithEncoding(enc) => {
                if self.doc().is_dirty() {
                    self.set_status("Save or undo your changes before reopening with another encoding".into());
                } else if let Err(e) = self.doc_mut().reopen_with(enc) {
                    self.set_status(format!("Can't reopen: {e}"));
                }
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

}

impl Handler for App {
    fn event(&mut self, host: &mut Host, ev: Event) -> bool {
        let result = self.event_inner(host, ev);
        self.fix_split();
        self.touch_mru();
        result
    }

    fn paint(&mut self, host: &mut Host) {
        self.fix_split();
        self.paint_frame(host);
        self.update_git(host);
        if self.folder.as_ref().is_some_and(|f| f.indexing()) || self.agent_popup_loading() {
            host.set_timer(TIMER_JOB, 60);
        }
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
                // Leaving through the left edge (into the resize border) keeps
                // the position: the rail reveal is still pending there.
                let via_left = self.mouse.map(|(x, _)| x <= RAIL_EDGE).unwrap_or(false);
                if !self.selecting && !via_left {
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
            Event::Timer(TIMER_RAIL) => {
                host.kill_timer(TIMER_RAIL);
                let over_rail = self.mouse.map(|(x, _)| x < RAIL_W).unwrap_or(false);
                if !over_rail && self.tab_drag.is_none() {
                    self.rail_open = false;
                    host.invalidate();
                }
            }
            Event::Timer(TIMER_ANIM) => host.invalidate(),
            Event::Timer(TIMER_JOB) => self.poll_folder_search(host),
            Event::Timer(TIMER_FOLLOW) => {
                let mut any = false;
                let mut changed = false;
                for k in 0..self.docs.len() {
                    if self.docs[k].follow {
                        any = true;
                        if self.docs[k].follow_tick() {
                            changed = true;
                            if k == self.active {
                                self.reveal(false);
                            }
                        }
                    }
                }
                if !any {
                    host.kill_timer(TIMER_FOLLOW);
                }
                if changed {
                    host.invalidate();
                }
            }
            Event::Timer(TIMER_RAIL_DWELL) => {
                host.kill_timer(TIMER_RAIL_DWELL);
                // Either the last event or the real cursor (leaving the client
                // into the resize border races with WM_MOUSELEAVE).
                let real = host.cursor_client().map(|(x, y)| x <= RAIL_EDGE && x > -RAIL_EDGE && y > 0.0 && y < self.size.1).unwrap_or(false);
                let at_edge = real || self.mouse.map(|(x, _)| x <= RAIL_EDGE).unwrap_or(false);
                if self.rail_dwell && at_edge && !self.rail_pinned {
                    self.rail_open = true;
                    host.invalidate();
                }
                self.rail_dwell = false;
            }
            Event::Wake => self.drain_bg(host),
            Event::Timer(TIMER_GIT) => {
                host.kill_timer(TIMER_GIT);
                self.update_git(host);
            }
            // Full-screen terminal apps own Alt; the palette stays on Ctrl+Shift+P.
            Event::AltTap if self.term_open && self.focus == Focus::Terminal => {}
            Event::AltTap => {
                self.alt_menu = !self.alt_menu;
                if !self.alt_menu {
                    self.menu = None;
                }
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
                    self.open_target(p);
                }
                self.schedule_persist(host);
                host.invalidate();
            }
            Event::CloseRequested => {
                let close = self.on_close_requested();
                host.invalidate();
                return close;
            }
            Event::SessionEnding => {
                self.persist_now();
                self.agent = None;
                self.agent_bg.clear();
            }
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

        self.step_motion();

        // Editor panes.
        let er = self.editor_rect();
        let i = self.active;
        self.docs[i].editor.layout_view(&self.gfx, er);
        self.docs[i].editor.view.bleed = (HEADER_H, FOOTER_H);
        if self.find.open {
            self.run_search();
        }
        let opts = PaintOpts {
            focused: self.focused && self.focus == Focus::Editor && self.prompt.is_none(),
            caret_on: self.caret_on,
            show_whitespace: self.settings.show_whitespace,
            mouse: self.mouse,
        };
        if self.docs[i].welcome {
            self.paint_welcome(er, true);
        } else {
            self.docs[i].editor.mask_secrets = self.settings.mask_secrets;
            self.docs[i].editor.sticky_scroll = self.settings.sticky_scroll;
            self.docs[i].editor.paint(&self.gfx, &self.theme, &opts);
            self.hits.push((er, Target::Editor));
        }
        if !self.first_frame {
            crate::prof("first frame: editor painted");
        }
        self.other_shelf = None;
        self.paint_other_pane();
        if self.picker.is_some() {
            let area = self.content_rect();
            self.paint_picker(area);
        }
        if self.git.is_some() {
            let area = self.content_rect();
            self.paint_git(area);
        }
        if self.agent_open && self.agent.is_some() {
            let area = self.content_rect();
            self.paint_agent(area);
        }
        if self.term_open {
            let area = self.content_rect();
            self.paint_terminal(area);
        }

        // No bands: text flows to the edges and softly fades out under the
        // floating chips.
        // Panes showing a sticky shelf already own their top strip.
        let bg = self.theme.editor_bg;
        let mut shelves: Vec<(f32, f32)> = self.other_shelf.into_iter().collect();
        let av = &self.docs[self.active].editor.view;
        if !av.sticky.is_empty() && self.picker.is_none() && self.git.is_none() && !self.agent_open && !self.term_open && !self.docs[self.active].welcome {
            shelves.push((av.rect.x, av.rect.right()));
        }
        shelves.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut spans = Vec::new();
        let mut x = 0.0f32;
        for (a, b) in shelves {
            if a > x {
                spans.push((x, a));
            }
            x = x.max(b);
        }
        if x < w {
            spans.push((x, w));
        }
        let steps = 9;
        for k in 0..steps {
            let f = 1.0 - k as f32 / steps as f32;
            let top_h = HEADER_H / steps as f32;
            let bot_h = FOOTER_H / steps as f32;
            for (a, b) in &spans {
                self.gfx.fill(Rect::new(*a, k as f32 * top_h, b - a, top_h + 0.5), bg.alpha(0.94 * f));
            }
            self.gfx.fill(Rect::new(0.0, h - (k as f32 + 1.0) * bot_h, w, bot_h + 0.5), bg.alpha(0.94 * f));
        }
        self.paint_header(host);
        self.paint_footer();
        if self.find.open {
            let p = self.motion.find.value();
            self.gfx.push_fade(p, 0.0, -6.0 * (1.0 - p));
            self.paint_find_panel();
            self.gfx.pop_fade();
        }
        self.paint_rail();
        self.paint_overlays();
        self.paint_drag_feedback();

        // 1px window border (Win11 DWM border colors don't apply to a
        // client-drawn frame). Hidden when maximized.
        if !host.is_maximized() {
            let c = if host.active { self.theme.window_border } else { self.theme.window_border_inactive };
            self.gfx.outline(Rect::new(0.0, 0.0, w, h), c);
        }

        if self.motion.animating() {
            host.set_timer(TIMER_ANIM, 8);
        } else {
            host.kill_timer(TIMER_ANIM);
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
        let title = format!("{}{}", if doc.is_dirty() { "● " } else { "" }, doc.title());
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
            None if y < HEADER_H => Hit::Caption,
            _ => Hit::Client,
        }
    }

    fn cursor_at(&self, x: f32, y: f32) -> Cursor {
        match self.target_at(x, y) {
            Some(Target::Editor) => match self.docs[self.active].editor.zone_at(x, y) {
                Zone::Text => Cursor::IBeam,
                _ => Cursor::Arrow,
            },
            Some(Target::FindInput | Target::ReplaceInput | Target::BarInput | Target::OtherPane | Target::PickerInput) => Cursor::IBeam,
            Some(Target::Divider) => Cursor::SizeWE,
            Some(Target::PreviewLink(_)) => Cursor::Hand,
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

/// The current time and date in the user's short formats, like Notepad's
/// F5 ("3:07 PM 12/12/2026").
fn local_time_date() -> String {
    use windows::core::PCWSTR;
    use windows::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, DATE_SHORTDATE, TIME_NOSECONDS};
    let mut t = [0u16; 64];
    let mut d = [0u16; 64];
    unsafe {
        let tn = GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, None, PCWSTR::null(), Some(&mut t));
        let dn = GetDateFormatEx(PCWSTR::null(), DATE_SHORTDATE, None, PCWSTR::null(), Some(&mut d), PCWSTR::null());
        let s = |buf: &[u16], n: i32| String::from_utf16_lossy(&buf[..(n.max(1) as usize - 1)]);
        format!("{} {}", s(&t, tn), s(&d, dn))
    }
}
