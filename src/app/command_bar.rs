//! The command bar (Ctrl+K): one input, prefix modes.
//!
//! - (no prefix)  open files (most recently used first) + recently closed
//! - `>`          commands
//! - `:`          go to line (`:42` or `:42:7`)
//! - `/`          find in file (hands off to the find panel)
//! - `#`          find in folder (results tab)

use windows::Win32::UI::Input::KeyboardAndMouse::*;

use super::commands::{self, Command};
use super::*;
use crate::gfx::{Align, Font, Icon};
use crate::platform::window::{Host, Mods};
use crate::ui::input::InputKey;

#[derive(Debug, Clone, PartialEq)]
pub enum BarItem {
    Doc(u64),
    Recent(PathBuf),
    Cmd(usize),
    Goto(usize, usize),
    /// A definition in the active document.
    Symbol(crate::text::outline::Symbol),
    Find(String),
    FindInFolder(String),
    /// A typed or pasted path, maybe with :line[:col].
    OpenPath(PathBuf, Option<usize>, Option<usize>),
    Open,
    New,
}

pub struct CommandBar {
    pub input: TextInput,
    pub items: Vec<BarItem>,
    pub selected: usize,
    pub scroll: usize,
    /// The active document's outline, built once when `@` is first typed.
    symbols: Option<Vec<crate::text::outline::Symbol>>,
}

const ROWS: usize = 11;
const ROW_H: f32 = 30.0;

fn parent_name(p: &Path) -> String {
    p.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

impl App {
    pub(super) fn open_bar(&mut self, prefix: &str) {
        let mut input = TextInput::new("Search open files     >  commands     @  symbol     :  line     /  find     #  in folder");
        input.set(prefix);
        self.bar = Some(CommandBar { input, items: Vec::new(), selected: 0, scroll: 0, symbols: None });
        self.focus = Focus::Bar;
        self.menu = None;
        self.rail_open = false;
        self.refilter_bar();
    }

    pub(super) fn close_bar(&mut self) {
        self.bar = None;
        if self.focus == Focus::Bar {
            // Back to the page that is showing, if any.
            self.focus = if self.term_open {
                Focus::Terminal
            } else if self.agent_open && self.agent.is_some() {
                Focus::Agent
            } else if self.git.is_some() {
                Focus::Git
            } else if self.picker.is_some() {
                Focus::Picker
            } else {
                Focus::Editor
            };
        }
    }

    pub(super) fn refilter_bar(&mut self) {
        let Some(bar) = &self.bar else { return };
        let q = bar.input.text();
        if q.starts_with('@') && bar.symbols.is_none() {
            let symbols = self.docs[self.active].editor.outline();
            self.bar.as_mut().unwrap().symbols = Some(symbols);
        }
        let bar = self.bar.as_ref().unwrap();
        let items: Vec<BarItem> = if let Some(rest) = q.strip_prefix('@') {
            let symbols = bar.symbols.as_deref().unwrap_or(&[]);
            let query = rest.trim();
            if query.is_empty() {
                symbols.iter().cloned().map(BarItem::Symbol).collect()
            } else {
                let mut scored: Vec<(i32, usize)> =
                    symbols.iter().enumerate().filter_map(|(i, s)| fuzzy_score(query, &s.name).map(|sc| (sc, i))).collect();
                scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
                scored.into_iter().map(|(_, i)| BarItem::Symbol(symbols[i].clone())).collect()
            }
        } else if let Some(rest) = q.strip_prefix('>') {
            let mut scored: Vec<(i32, usize)> = commands::COMMANDS
                .iter()
                .enumerate()
                .filter_map(|(i, c)| fuzzy_score(rest.trim(), c.label).map(|s| (s, i)))
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            scored.into_iter().map(|(_, i)| BarItem::Cmd(i)).collect()
        } else if let Some(rest) = q.strip_prefix(':') {
            let mut parts = rest.trim().split([':', ',']);
            match parts.next().and_then(|l| l.trim().parse::<usize>().ok()) {
                Some(line) => vec![BarItem::Goto(line, parts.next().and_then(|c| c.trim().parse().ok()).unwrap_or(1))],
                None => Vec::new(),
            }
        } else if let Some(rest) = q.strip_prefix('#') {
            if rest.trim().is_empty() { Vec::new() } else { vec![BarItem::FindInFolder(rest.trim().to_string())] }
        } else if let Some(rest) = q.strip_prefix('/') {
            if rest.is_empty() { Vec::new() } else { vec![BarItem::Find(rest.to_string())] }
        } else {
            let query = q.trim();
            let mut scored: Vec<(i32, usize, BarItem)> = Vec::new();
            for (rank, id) in self.mru.iter().enumerate() {
                if let Some(d) = self.docs.iter().find(|d| d.id == *id) {
                    let label = format!("{} {}", d.title(), d.path.as_ref().map(|p| parent_name(p)).unwrap_or_default());
                    if let Some(s) = fuzzy_score(query, &label) {
                        scored.push((s, rank, BarItem::Doc(*id)));
                    }
                }
            }
            for (rank, p) in self.closed.iter().rev().take(20).enumerate() {
                if self.docs.iter().any(|d| d.path.as_deref() == Some(p.as_path())) {
                    continue;
                }
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if let Some(s) = fuzzy_score(query, &format!("{name} {}", parent_name(p))) {
                    scored.push((s - 2, 1000 + rank, BarItem::Recent(p.clone())));
                }
            }
            if query.is_empty() {
                scored.sort_by_key(|x| x.1);
            } else {
                scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            }
            let mut items: Vec<BarItem> = scored.into_iter().map(|x| x.2).collect();
            // A pasted path (`src\main.rs:42`, `C:\x\a.log`) opens directly.
            if query.contains(['\\', '/', ':']) {
                let (p, line, col) = crate::text::indent::split_target(query);
                let base = self.search_root().unwrap_or_default();
                let p = crate::text::indent::resolve(&base, &p);
                if p.is_file() {
                    items.insert(0, BarItem::OpenPath(p, line, col));
                }
            }
            items.push(BarItem::Open);
            items.push(BarItem::New);
            items
        };
        let bar = self.bar.as_mut().unwrap();
        bar.items = items;
        // With no query the current file is first: preselect the next one
        // (Ctrl+K, Enter = flip to the previous file).
        bar.selected = if q.is_empty() && bar.items.len() > 2 { 1 } else { 0 };
        bar.scroll = 0;
    }

    pub(super) fn bar_run(&mut self, host: &mut Host, item: BarItem) {
        self.close_bar();
        match item {
            BarItem::Doc(id) => {
                if let Some(i) = self.docs.iter().position(|d| d.id == id) {
                    self.active = i;
                }
            }
            BarItem::Recent(p) => {
                self.open_path(&p);
            }
            BarItem::Cmd(i) => self.exec(host, commands::COMMANDS[i].cmd),
            BarItem::Goto(line, col) => self.goto(line, col),
            BarItem::Symbol(sym) => {
                // Land on the name, not the indentation.
                let col = self.docs[self.active].editor.buffer.line_text(sym.line).chars().take_while(|c| c.is_whitespace()).count();
                self.goto(sym.line + 1, col + 1);
            }
            BarItem::OpenPath(path, line, col) => {
                if self.open_path(&path) {
                    if let Some(line) = line {
                        self.goto(line, col.unwrap_or(1));
                    }
                }
            }
            BarItem::Find(text) => {
                self.find.query.set(&text);
                self.find.open = true;
                self.find.origin = self.docs[self.active].editor.primary_sel().start();
                self.focus = Focus::Find;
                self.search_incremental();
            }
            BarItem::FindInFolder(q) => self.start_folder_search(host, q),
            BarItem::Open => self.exec(host, Command::Open),
            BarItem::New => self.exec(host, Command::NewTab),
        }
        self.schedule_persist(host);
        host.invalidate();
    }

    pub(super) fn bar_key(&mut self, host: &mut Host, k: VIRTUAL_KEY, mods: Mods) -> bool {
        let Some(bar) = &mut self.bar else { return false };
        let n = bar.items.len();
        match k {
            VK_ESCAPE => self.close_bar(),
            VK_DOWN => bar.selected = if n == 0 { 0 } else { (bar.selected + 1) % n },
            VK_UP => bar.selected = if n == 0 { 0 } else { (bar.selected + n - 1) % n },
            VK_NEXT => bar.selected = (bar.selected + ROWS).min(n.saturating_sub(1)),
            VK_PRIOR => bar.selected = bar.selected.saturating_sub(ROWS),
            VK_TAB if n > 0 => bar.selected = if mods.shift { (bar.selected + n - 1) % n } else { (bar.selected + 1) % n },
            VK_RETURN => {
                if let Some(item) = bar.items.get(bar.selected).cloned() {
                    self.bar_run(host, item);
                }
            }
            _ => match bar.input.key(self.hwnd, k.0, mods) {
                InputKey::Changed => self.refilter_bar(),
                InputKey::Handled => {}
                // Let global shortcuts through (Ctrl+S etc.); the bar's own
                // shortcuts just retype the prefix.
                InputKey::Ignored => match commands::lookup(k.0, mods) {
                    Some(Command::QuickOpen) => self.open_bar(""),
                    Some(Command::CommandPalette) => self.open_bar(">"),
                    Some(Command::GotoLine) => self.open_bar(":"),
                    Some(Command::FindInFolder) => self.open_bar("#"),
                    _ => return false,
                },
            },
        }
        self.bump_caret(host);
        true
    }

    pub(super) fn paint_bar(&mut self) {
        let t = self.theme.clone();
        let content = self.content_rect();
        let pw = (content.w - 40.0).min(640.0).max(200.0);
        let x = (content.x + (content.w - pw) / 2.0).round();
        let y = HEADER_H + 6.0;
        let bar = self.bar.as_mut().unwrap();
        let n = bar.items.len();
        if bar.selected < bar.scroll {
            bar.scroll = bar.selected;
        } else if bar.selected >= bar.scroll + ROWS {
            bar.scroll = bar.selected + 1 - ROWS;
        }
        let shown = n.min(ROWS);
        let height = 50.0 + shown as f32 * ROW_H + if shown > 0 { 8.0 } else { 0.0 };
        let panel = Rect::new(x, y, pw, height);
        self.panel(panel);
        self.hits.push((panel, Target::BarPanel));

        // Input row: hand-drawn magnifier + borderless input.
        self.gfx.icon(Icon::Search, Rect::new(x + 14.0, y + 15.0, 16.0, 16.0), t.text_muted, 1.0);
        let input = Rect::new(x + 38.0, y + 8.0, pw - 50.0, 32.0);
        let (focused, caret) = (self.focused, self.caret_on);
        let bar = self.bar.as_mut().unwrap();
        bar.input.paint_plain(&self.gfx, &t, input, focused, caret);
        self.hits.push((input, Target::BarInput));
        self.gfx.fill(Rect::new(x + 1.0, y + 48.0, pw - 2.0, 1.0), t.border);

        let bar = self.bar.as_ref().unwrap();
        let (scroll, selected, items) = (bar.scroll, bar.selected, bar.items.clone());
        let bar_query_empty = bar.input.text().trim_start_matches('@').trim().is_empty();
        for (k, item) in items.iter().enumerate().skip(scroll).take(ROWS) {
            let ry = y + 52.0 + (k - scroll) as f32 * ROW_H;
            let r = Rect::new(x + 4.0, ry, pw - 8.0, ROW_H);
            if k == selected {
                self.gfx.fill(r, t.active);
                self.gfx.fill(Rect::new(r.x, r.y + 6.0, 2.0, r.h - 12.0), t.accent);
            }
            let label_r = Rect::new(r.x + 34.0, r.y, r.w - 200.0, r.h);
            let icon_r = Rect::new(r.x + 12.0, r.y + 8.0, 14.0, 14.0);
            let right_r = Rect::new(r.right() - 170.0, r.y, 158.0, r.h);
            match item {
                BarItem::Doc(id) => {
                    if let Some(d) = self.docs.iter().find(|d| d.id == *id) {
                        if d.is_dirty() {
                            self.gfx.fill_round(Rect::new(icon_r.x + 4.0, icon_r.y + 4.0, 6.0, 6.0), 3.0, t.text);
                        }
                        self.gfx.text(&d.title(), Font::Ui, label_r, t.text, Align::Left);
                        let dir = d.path.as_ref().map(|p| parent_name(p)).unwrap_or_else(|| "unsaved".into());
                        self.gfx.text(&dir, Font::UiSmall, right_r, t.text_dim, Align::Right);
                    }
                }
                BarItem::Recent(p) => {
                    self.gfx.icon(Icon::Folder, icon_r, t.text_dim, 0.9);
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.gfx.text(&name, Font::Ui, label_r, t.text_muted, Align::Left);
                    self.gfx.text(&format!("recent · {}", parent_name(p)), Font::UiSmall, right_r, t.text_dim, Align::Right);
                }
                BarItem::Cmd(i) => {
                    let info = &commands::COMMANDS[*i];
                    self.gfx.text(info.label, Font::Ui, label_r, t.text, Align::Left);
                    self.gfx.text(&commands::key_hint(info.cmd), Font::UiSmall, right_r, t.text_dim, Align::Right);
                }
                BarItem::Symbol(sym) => {
                    // Kind tag, then the name indented by nesting depth.
                    let indent = if bar_query_empty { sym.depth.min(6) as f32 * 14.0 } else { 0.0 };
                    let tag_w = self.gfx.measure(sym.kind, Font::UiSmall) + 10.0;
                    let tag = Rect::new(label_r.x + indent, label_r.y + (label_r.h - 18.0) / 2.0, tag_w, 18.0);
                    self.gfx.sketch_rect(tag, t.border_strong, 1.0, 90);
                    self.gfx.text(sym.kind, Font::UiSmall, tag, t.accent, Align::Center);
                    let name_r = Rect::new(tag.right() + 8.0, label_r.y, (label_r.right() - tag.right() - 8.0).max(0.0), label_r.h);
                    self.gfx.text(&sym.name, Font::Ui, name_r, t.text, Align::Left);
                    self.gfx.text(&format!(":{}", sym.line + 1), Font::UiSmall, right_r, t.text_dim, Align::Right);
                }
                BarItem::Goto(l, c) => {
                    self.gfx.icon(Icon::ArrowDown, icon_r, t.text_muted, 0.9);
                    let total = self.docs[self.active].editor.buffer.len_lines();
                    self.gfx.text(&format!("Go to line {l}, column {c}"), Font::Ui, label_r, t.text, Align::Left);
                    self.gfx.text(&format!("{total} lines"), Font::UiSmall, right_r, t.text_dim, Align::Right);
                }
                BarItem::Find(s) => {
                    self.gfx.icon(Icon::Search, icon_r, t.text_muted, 0.9);
                    self.gfx.text(&format!("Find “{s}”"), Font::Ui, label_r, t.text, Align::Left);
                }
                BarItem::FindInFolder(q) => {
                    self.gfx.icon(Icon::Search, icon_r, t.text_muted, 0.9);
                    self.gfx.text(&format!("Find “{q}” in folder"), Font::Ui, label_r, t.text, Align::Left);
                    let root = self.search_root().map(|r| r.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).unwrap_or_else(|| "no folder".into());
                    self.gfx.text(&root, Font::UiSmall, right_r, t.text_dim, Align::Right);
                }
                BarItem::OpenPath(path, line, _) => {
                    self.gfx.icon(Icon::File, icon_r, t.text_muted, 0.9);
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let label = match line {
                        Some(l) => format!("Open {name} at line {l}"),
                        None => format!("Open {name}"),
                    };
                    self.gfx.text(&label, Font::Ui, label_r, t.text, Align::Left);
                    let dir = path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                    self.gfx.text(&dir, Font::UiSmall, right_r, t.text_dim, Align::Right);
                }
                BarItem::Open => {
                    self.gfx.icon(Icon::Folder, icon_r, t.text_muted, 0.9);
                    self.gfx.text("Open file…", Font::Ui, label_r, t.text_muted, Align::Left);
                    self.gfx.text("Ctrl+O", Font::UiSmall, right_r, t.text_dim, Align::Right);
                }
                BarItem::New => {
                    self.gfx.icon(Icon::Plus, icon_r, t.text_muted, 0.9);
                    self.gfx.text("New file", Font::Ui, label_r, t.text_muted, Align::Left);
                    self.gfx.text("Ctrl+N", Font::UiSmall, right_r, t.text_dim, Align::Right);
                }
            }
            self.hits.push((r, Target::BarItem(k)));
        }
    }
}
