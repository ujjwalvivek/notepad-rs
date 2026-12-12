//! Terminal page (Ctrl+`): shell sessions drawn on the app's own surface,
//! in place of the text like the file picker.
//!
//! Top: a chip per session (+ new), the working folder, close. Body: the
//! screen in a hand-drawn box; box-drawing and block characters are drawn
//! as strokes so frames stay crisp and joined. Sessions keep running while
//! the page is closed; the footer shows them.
//!
//! Keys go to the shell, except: Ctrl+` (close), Ctrl+Shift+C / V,
//! Ctrl+V, Shift+Insert (paste), Ctrl+C with a selection (copy),
//! Ctrl+Shift+T / W (new / close session), Shift+PgUp / PgDn (scroll),
//! and the app's Ctrl+Shift shortcuts.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows::Win32::UI::Input::KeyboardAndMouse::*;

use super::*;
use crate::gfx::{rgb, Align, Color, Font, Icon};
use crate::platform::window::{Host, Mods};
use crate::term::pty::{PtyEvent, Sink};
use crate::term::screen::{self, Cell, Col, CursorShape};
use crate::term::{self, Pos, Session as Shell};

#[derive(Default)]
pub struct TermPage {
    pub sessions: Vec<Shell>,
    pub active: usize,
    next_id: u64,
    /// Dragging out a selection.
    pub selecting: bool,
    /// The grid's top-left and cell size from the last paint.
    grid: Rect,
    /// Sessions behind the "+N" chip (last paint).
    pub hidden: Vec<usize>,
}

impl App {
    /// Where a new terminal starts: the open folder, else the current
    /// file's folder, else home.
    fn term_cwd(&self) -> PathBuf {
        if let Some(f) = &self.folder {
            return f.root.clone();
        }
        if let Some(dir) = self.doc().path.as_deref().and_then(Path::parent) {
            if dir.is_dir() {
                return dir.to_path_buf();
            }
        }
        std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\"))
    }

    fn term_sink(&self, id: u64) -> Sink {
        let (tx, waker) = (self.bg_tx.clone(), self.waker);
        Arc::new(move |ev| {
            if tx.send(Bg::Term { id, ev }).is_ok() {
                waker.wake();
            }
        })
    }

    pub(super) fn toggle_terminal(&mut self) {
        if self.term_open {
            self.close_terminal();
        } else {
            self.open_terminal(None);
        }
    }

    /// Show the page; with `dir`, always start a new session there.
    pub(super) fn open_terminal(&mut self, dir: Option<PathBuf>) {
        if dir.is_some() || self.term.sessions.is_empty() {
            let cwd = dir.unwrap_or_else(|| self.term_cwd());
            self.new_terminal(cwd);
        }
        self.term_open = true;
        self.focus = Focus::Terminal;
        self.picker = None;
        self.git = None;
        self.agent_open = false;
        self.close_bar();
        self.menu = None;
        self.rail_open = false;
        if let Some(s) = self.term.sessions.get_mut(self.term.active) {
            s.unseen = false;
        }
    }

    pub(super) fn close_terminal(&mut self) {
        self.term_open = false;
        self.term.selecting = false;
        if self.focus == Focus::Terminal {
            self.focus = Focus::Editor;
        }
    }

    fn new_terminal(&mut self, cwd: PathBuf) {
        let id = self.term.next_id;
        self.term.next_id += 1;
        let cmd = term::default_shell(&self.settings.terminal_shell);
        let a = self.theme.accent.0;
        let launch = term::launch(&cmd, self.settings.terminal_prompt, ((a >> 24) as u8, (a >> 16) as u8, (a >> 8) as u8));
        // Size from the last layout; the first paint corrects it.
        let (cols, rows) = self.term_grid_size(self.content_rect());
        let sink = self.term_sink(id);
        let s = Shell::start(id, launch, &cwd, cols, rows, sink);
        self.term.sessions.push(s);
        self.term.active = self.term.sessions.len() - 1;
    }

    fn close_session(&mut self, i: usize) {
        if i >= self.term.sessions.len() {
            return;
        }
        // Dropping the session closes its pseudoconsole and ends the shell.
        self.term.sessions.remove(i);
        if self.term.sessions.is_empty() {
            self.term.active = 0;
            self.close_terminal();
        } else {
            self.term.active = self.term.active.min(self.term.sessions.len() - 1);
            if i < self.term.active {
                self.term.active -= 1;
            }
        }
    }

    /// Output / exit from a shell's threads.
    pub(super) fn term_event(&mut self, id: u64, ev: PtyEvent) {
        let visible = self.term_open;
        let active_id = self.term.sessions.get(self.term.active).map(|s| s.id);
        let Some(s) = self.term.sessions.iter_mut().find(|s| s.id == id) else { return };
        match ev {
            PtyEvent::Output(bytes) => {
                s.feed(&bytes);
                if !visible || active_id != Some(id) {
                    s.unseen = true;
                }
            }
            PtyEvent::Exit(code) => s.exit(code),
        }
    }

    /// Columns × rows that fit the page body.
    fn term_grid_size(&self, area: Rect) -> (usize, usize) {
        let body = term_body(area);
        let cols = ((body.w - PAD_X * 2.0 - 8.0) / self.gfx.adv.max(1.0)).floor().max(10.0) as usize;
        let rows = ((body.h - PAD_Y * 2.0) / self.gfx.term_h.max(1.0)).floor().max(3.0) as usize;
        (cols, rows)
    }

    fn term_active(&mut self) -> Option<&mut Shell> {
        let i = self.term.active;
        self.term.sessions.get_mut(i)
    }

    // ------------------------------------------------------------ input

    pub(super) fn term_key(&mut self, k: VIRTUAL_KEY, mods: Mods) -> bool {
        let ctrl_shift = mods.ctrl && mods.shift && !mods.alt;
        // Page / clipboard / session keys.
        match k {
            VK_OEM_3 if mods.ctrl && !mods.alt => {
                self.close_terminal();
                return true;
            }
            VK_C if ctrl_shift => {
                self.term_copy();
                return true;
            }
            VK_C if mods.ctrl && !mods.alt && self.term_active().map(|s| s.sel.is_some()).unwrap_or(false) => {
                self.term_copy();
                if let Some(s) = self.term_active() {
                    s.sel = None;
                }
                return true;
            }
            VK_V if mods.ctrl && !mods.alt => {
                self.term_paste();
                return true;
            }
            VK_INSERT if mods.shift && !mods.ctrl => {
                self.term_paste();
                return true;
            }
            VK_INSERT if mods.ctrl && !mods.shift => {
                self.term_copy();
                return true;
            }
            VK_T if ctrl_shift => {
                let cwd = self.term_active().map(|s| s.screen.cwd.clone().unwrap_or_else(|| s.cwd.clone())).unwrap_or_else(|| self.term_cwd());
                self.new_terminal(cwd);
                return true;
            }
            VK_W if ctrl_shift => {
                let i = self.term.active;
                self.close_session(i);
                return true;
            }
            VK_PRIOR | VK_NEXT if mods.shift && !mods.ctrl => {
                let rows = self.term_active().map(|s| s.screen.rows).unwrap_or(10);
                self.term_scroll(if k == VK_PRIOR { rows as f32 - 1.0 } else { -(rows as f32 - 1.0) });
                return true;
            }
            VK_UP | VK_DOWN | VK_HOME | VK_END if ctrl_shift => {
                let n = match k {
                    VK_UP => 1.0,
                    VK_DOWN => -1.0,
                    VK_HOME => 1.0e9,
                    _ => -1.0e9,
                };
                self.term_scroll(n);
                return true;
            }
            VK_TAB if mods.ctrl && !mods.alt => {
                let n = self.term.sessions.len();
                if n > 1 {
                    self.term.active = if mods.shift { (self.term.active + n - 1) % n } else { (self.term.active + 1) % n };
                    if let Some(s) = self.term_active() {
                        s.unseen = false;
                    }
                }
                return true;
            }
            _ => {}
        }
        // The app keeps its Ctrl+Shift shortcuts, zoom, and Alt+F4.
        if ctrl_shift && !matches!(k, VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT | VK_HOME | VK_END | VK_TAB | VK_BACK | VK_DELETE | VK_RETURN) {
            return false;
        }
        if mods.ctrl && !mods.alt && matches!(k, VK_OEM_PLUS | VK_OEM_MINUS | VK_ADD | VK_SUBTRACT | VK_0) {
            return false;
        }
        if mods.alt && k == VK_F4 {
            return false;
        }
        // Exited: Enter starts the shell again.
        if k == VK_RETURN && self.term_active().map(|s| s.exited.is_some()).unwrap_or(false) {
            let id = self.term_active().map(|s| s.id).unwrap_or(0);
            let sink = self.term_sink(id);
            if let Some(s) = self.term_active() {
                s.restart(sink);
            }
            return true;
        }
        let app_cursor = self.term_active().map(|s| s.screen.app_cursor).unwrap_or(false);
        match term::key_bytes(k.0, mods.ctrl, mods.shift, mods.alt, app_cursor) {
            Some(bytes) => {
                self.term_send(&bytes);
                true
            }
            // Characters arrive as WM_CHAR; claim the key so the app's
            // single-key shortcuts stay out of the way.
            None => true,
        }
    }

    fn term_send(&mut self, bytes: &[u8]) {
        if let Some(s) = self.term_active() {
            s.scroll = 0;
            s.sel = None;
            s.write(bytes);
        }
    }

    pub(super) fn term_char(&mut self, c: char) {
        let mut buf = [0u8; 4];
        let bytes = c.encode_utf8(&mut buf).as_bytes().to_vec();
        self.term_send(&bytes);
    }

    fn term_copy(&mut self) {
        let text = self.term_active().map(|s| s.selection_text()).unwrap_or_default();
        if !text.is_empty() {
            clipboard::set(self.hwnd, &text);
            self.set_status("Copied".into());
        }
    }

    fn term_paste(&mut self) {
        if let Some(text) = clipboard::get(self.hwnd) {
            if let Some(s) = self.term_active() {
                s.scroll = 0;
                s.sel = None;
                s.paste(&text);
            }
        }
    }

    /// Scroll history by `lines` (positive = back in time).
    fn term_scroll(&mut self, lines: f32) {
        if let Some(s) = self.term_active() {
            let max = s.screen.scrollback.len() as f32;
            s.scroll = (s.scroll as f32 + lines).clamp(0.0, max) as usize;
        }
    }

    pub(super) fn term_wheel(&mut self, dy: f32) {
        let alt = self.term_active().map(|s| (s.screen.alt_screen(), s.screen.app_cursor));
        match alt {
            // Full-screen apps (less, vim, htop): the wheel scrolls them.
            Some((true, app)) => {
                let key = if dy > 0.0 { if app { "\x1bOA" } else { "\x1b[A" } } else if app { "\x1bOB" } else { "\x1b[B" };
                let n = (dy.abs() * 3.0).round().max(1.0) as usize;
                if let Some(s) = self.term_active() {
                    s.write(key.repeat(n).as_bytes());
                }
            }
            Some((false, _)) => self.term_scroll(dy * 3.0),
            None => {}
        }
    }

    /// Cell under a point, as a selection end.
    fn term_pos(&self, x: f32, y: f32) -> Option<Pos> {
        let s = self.term.sessions.get(self.term.active)?;
        let g = self.term.grid;
        let col = ((x - g.x) / self.gfx.adv.max(1.0)).floor().clamp(0.0, (s.screen.cols - 1) as f32) as usize;
        let row = ((y - g.y) / self.gfx.term_h.max(1.0)).floor().clamp(0.0, (s.screen.rows - 1) as f32) as usize;
        let idx = s.first_visible() + row;
        Some((s.line_id(idx), col))
    }

    pub(super) fn term_click(&mut self, host: &mut Host, target: Target, x: f32, y: f32, clicks: u32, right: bool) {
        self.focus = Focus::Terminal;
        match target {
            Target::TermTab(i) if i < self.term.sessions.len() => {
                self.term.active = i;
                self.term.sessions[i].unseen = false;
            }
            Target::TermTabClose(i) => self.close_session(i),
            Target::TermMore => {
                let r = self.hits.iter().rev().find(|h| h.1 == Target::TermMore).map(|h| h.0);
                let anchor = r.map(|r| (r.x, r.bottom() + 4.0)).unwrap_or((x, y));
                self.open_menu(MenuKind::TermMore, anchor, false);
                return;
            }
            Target::TermNew => {
                let cwd = self.term_cwd();
                self.new_terminal(cwd);
            }
            Target::TermClose => self.close_terminal(),
            Target::TermLive => {
                if let Some(s) = self.term_active() {
                    s.scroll = 0;
                }
            }
            Target::TermCwd => {
                let dir = self.term_active().map(|s| s.screen.cwd.clone().unwrap_or_else(|| s.cwd.clone()));
                if let Some(d) = dir {
                    clipboard::set(self.hwnd, &d.display().to_string());
                    self.set_status("Folder path copied".into());
                }
            }
            Target::TermPage if right => {
                // Windows Terminal habit: right-click copies a selection,
                // else pastes.
                if self.term_active().map(|s| s.sel.is_some()).unwrap_or(false) {
                    self.term_copy();
                    if let Some(s) = self.term_active() {
                        s.sel = None;
                    }
                } else {
                    self.term_paste();
                }
            }
            Target::TermPage => {
                let Some(pos) = self.term_pos(x, y) else { return };
                let inside = self.term.grid.contains(x, y);
                let Some(s) = self.term_active() else { return };
                if !inside {
                    s.sel = None;
                    return;
                }
                match clicks {
                    2 => s.sel = Some(s.word_at(pos)),
                    3 => s.sel = Some(((pos.0, 0), (pos.0, s.screen.cols - 1))),
                    _ => {
                        s.sel = Some((pos, pos));
                        self.term.selecting = true;
                        host.capture();
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn term_drag(&mut self, x: f32, y: f32) {
        if !self.term.selecting {
            return;
        }
        let g = self.term.grid;
        // Dragging past the edges scrolls history.
        if y < g.y {
            self.term_scroll(1.0);
        } else if y > g.bottom() {
            self.term_scroll(-1.0);
        }
        if let Some(pos) = self.term_pos(x, y) {
            if let Some(s) = self.term_active() {
                if let Some(sel) = &mut s.sel {
                    sel.1 = pos;
                }
            }
        }
    }

    /// Ends a drag; a click without movement leaves no selection.
    pub(super) fn term_mouse_up(&mut self) -> bool {
        if !self.term.selecting {
            return false;
        }
        self.term.selecting = false;
        if let Some(s) = self.term_active() {
            if matches!(s.sel, Some((a, b)) if a == b) {
                s.sel = None;
            }
        }
        true
    }

    /// Footer chip: always there (icon drawn by the footer), naming the
    /// session(s); accent while open or with unseen output.
    pub(super) fn term_chip(&self) -> (String, Color) {
        let n = self.term.sessions.len();
        let unseen = self.term.sessions.iter().any(|s| s.unseen);
        let label = match n {
            0 => String::new(),
            1 => session_label(&self.term.sessions[0]),
            n => format!("{n} terminals"),
        };
        (label, if self.term_open || unseen { self.theme.accent } else { self.theme.text_dim })
    }

    // ------------------------------------------------------------ paint

    pub(super) fn paint_terminal(&mut self, area: Rect) {
        let t = self.theme.clone();
        let focused = self.focused && self.focus == Focus::Terminal;
        let mouse = self.mouse;
        let hovered = move |r: Rect| mouse.map(|(x, y)| r.contains(x, y)).unwrap_or(false);
        let (cols, rows) = self.term_grid_size(area);
        let page_h = self.size.1;
        if let Some(s) = self.term.sessions.get_mut(self.term.active) {
            s.resize(cols, rows);
        }
        let gfx = &self.gfx;
        let mut hits: Vec<(Rect, Target)> = vec![(area, Target::TermPage)];
        gfx.fill(Rect::new(area.x, 0.0, area.w, page_h), t.editor_bg);
        let x0 = area.x + 24.0;
        let right = area.right() - 24.0;
        let y = area.y + 8.0;

        // Row 1: title chip, one chip per session, new.
        let title = "Terminal";
        let tw = gfx.measure(title, Font::UiStrong) + 40.0;
        let tr = Rect::new(x0, y, tw, 26.0);
        gfx.fill(tr, t.editor_bg);
        gfx.sketch_rect(tr, t.accent.alpha(0.6), 1.0, 71);
        gfx.icon(Icon::Terminal, Rect::new(tr.x + 9.0, tr.y + 6.0, 14.0, 14.0), t.accent, 1.0);
        gfx.text(title, Font::UiStrong, Rect::new(tr.x + 28.0, tr.y, tw - 32.0, 26.0), t.text, Align::Left);

        // Right side first (close, folder) so session chips know their room.
        let close = Rect::new(right - 26.0, y, 26.0, 26.0);
        let hot = hovered(close);
        gfx.fill(close, if hot { t.hover } else { t.editor_bg });
        gfx.sketch_rect(close, if hot { t.text_muted } else { t.border_strong }, 1.0, 72);
        gfx.icon(Icon::Close, Rect::new(close.x + 6.0, close.y + 6.0, 14.0, 14.0), if hot { t.text } else { t.text_muted }, 1.0);
        hits.push((close, Target::TermClose));
        let active = self.term.sessions.get(self.term.active);
        let mut chips_end = close.x - 10.0;
        if let Some(s) = active {
            let dir = s.screen.cwd.clone().unwrap_or_else(|| s.cwd.clone());
            let label = tidy_path(&dir);
            let w = (gfx.measure(&label, Font::Ui) + 38.0).min((close.x - tr.right()) * 0.45).max(80.0);
            let r = Rect::new(close.x - 10.0 - w, y, w, 26.0);
            let hot = hovered(r);
            gfx.fill(r, if hot { t.hover } else { t.editor_bg });
            gfx.sketch_rect(r, if hot { t.text_muted } else { t.border_strong }, 1.0, 73);
            gfx.icon(Icon::FolderOpen, Rect::new(r.x + 9.0, r.y + 6.0, 14.0, 14.0), t.text_dim, 1.0);
            gfx.text(&label, Font::Ui, Rect::new(r.x + 28.0, r.y, r.w - 34.0, 26.0), if hot { t.text } else { t.text_muted }, Align::Left);
            hits.push((r, Target::TermCwd));
            chips_end = r.x - 10.0;
        }
        // Status dots sit on the text's x-height (not the box middle).
        // Which session chips fit (the current one always does); the rest
        // go behind a "+N" chip that lists them.
        let n = self.term.sessions.len();
        let widths: Vec<f32> = self.term.sessions.iter().map(|s| (gfx.measure(&session_label(s), Font::Ui) + 56.0).min(220.0)).collect();
        let room = chips_end - (tr.right() + 10.0) - 34.0;
        let mut shown: Vec<usize> = Vec::new();
        let mut used = 0.0;
        for i in 0..n {
            let more = if i + 1 < n { 52.0 } else { 0.0 };
            if used + widths[i] + 6.0 + more > room {
                break;
            }
            used += widths[i] + 6.0;
            shown.push(i);
        }
        if !shown.contains(&self.term.active) && self.term.active < n {
            while !shown.is_empty() && used + widths[self.term.active] + 6.0 + 52.0 > room {
                let last = shown.pop().unwrap();
                used -= widths[last] + 6.0;
            }
            shown.push(self.term.active);
        }
        let hidden: Vec<usize> = (0..n).filter(|i| !shown.contains(i)).collect();
        let mut cx = tr.right() + 10.0;
        for &i in &shown {
            let s = &self.term.sessions[i];
            let label = session_label(s);
            let w = widths[i];
            let r = Rect::new(cx, y, w, 26.0);
            let current = i == self.term.active;
            let hot = hovered(r);
            gfx.fill(r, if current { t.active } else if hot { t.hover } else { t.editor_bg });
            gfx.sketch_rect(r, if current { t.text_muted } else { t.border_strong }, 1.0, 80 + i as u32);
            let dot = if s.exited.is_some() {
                t.text_dim
            } else if s.unseen {
                t.accent
            } else {
                t.git_added
            };
            gfx.fill(Rect::new(r.x + 10.0, r.y + 12.0, 5.0, 5.0), dot);
            gfx.text(&label, Font::Ui, Rect::new(r.x + 22.0, r.y, w - 46.0, 26.0), if current || hot { t.text } else { t.text_muted }, Align::Left);
            hits.push((r, Target::TermTab(i)));
            let xr = Rect::new(r.right() - 22.0, r.y + 5.0, 16.0, 16.0);
            if hot || current {
                let xh = hovered(xr);
                if xh {
                    gfx.fill(xr, t.hover);
                }
                gfx.icon(Icon::Close, Rect::new(xr.x + 2.0, xr.y + 2.0, 12.0, 12.0), if xh { t.text } else { t.text_dim }, 1.0);
                hits.push((xr, Target::TermTabClose(i)));
            }
            cx += w + 6.0;
        }
        if !hidden.is_empty() {
            let label = format!("+{}", hidden.len());
            let w = gfx.measure(&label, Font::Ui) + 30.0;
            let r = Rect::new(cx, y, w, 26.0);
            let hot = hovered(r);
            let busy = hidden.iter().any(|&i| self.term.sessions[i].unseen);
            gfx.fill(r, if hot { t.hover } else { t.editor_bg });
            gfx.sketch_rect(r, if hot { t.text_muted } else { t.border_strong }, 1.0, 78);
            if busy {
                gfx.fill(Rect::new(r.x + 9.0, r.y + 12.0, 5.0, 5.0), t.accent);
            }
            gfx.text(&label, Font::Ui, Rect::new(r.x + 18.0, r.y, w - 22.0, 26.0), if hot { t.text } else { t.text_muted }, Align::Left);
            hits.push((r, Target::TermMore));
            cx += w + 6.0;
        }
        self.term.hidden = hidden;
        let plus = Rect::new(cx, y, 26.0, 26.0);
        let hot = hovered(plus);
        gfx.fill(plus, if hot { t.hover } else { t.editor_bg });
        gfx.sketch_rect(plus, if hot { t.text_muted } else { t.border_strong }, 1.0, 79);
        gfx.icon(Icon::Plus, Rect::new(plus.x + 6.0, plus.y + 6.0, 14.0, 14.0), if hot { t.text } else { t.text_muted }, 1.0);
        hits.push((plus, Target::TermNew));

        // Body: the screen sits straight on the page, like the git and
        // agent pages; no box, no second surface.
        let body = term_body(area);
        let surface = t.editor_bg;
        let grid = Rect::new(body.x + PAD_X, body.y + PAD_Y, cols as f32 * gfx.adv, rows as f32 * gfx.term_h);
        self.term.grid = grid;
        let Some(s) = self.term.sessions.get(self.term.active) else {
            self.hits.extend(hits);
            return;
        };
        let palette = ansi_palette(&t);
        let (adv, lh) = (gfx.adv, gfx.term_h);
        let first = s.first_visible();
        let sel = s.sel.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        gfx.push_clip(body);
        for r in 0..rows {
            let idx = first + r;
            let Some(line) = s.screen.any_line(idx) else { break };
            let id = s.line_id(idx);
            let ry = grid.y + r as f32 * lh;
            let cells = &line.cells[..line.cells.len().min(cols)];
            // Prompt rows: a soft tint (like the editor's current line)
            // marks where each command starts; no rules.
            if line.mark.is_some() {
                gfx.fill(Rect::new(body.x + TINT_INSET, ry, body.w - TINT_INSET * 2.0, lh), t.active_line);
            }
            // Backgrounds, in runs.
            let mut c0 = 0;
            while c0 < cells.len() {
                let bg = cell_colors(&cells[c0], &t, &palette, surface).1;
                let mut c1 = c0 + 1;
                while c1 < cells.len() && cell_colors(&cells[c1], &t, &palette, surface).1 == bg {
                    c1 += 1;
                }
                if let Some(bg) = bg {
                    gfx.fill(Rect::new(grid.x + c0 as f32 * adv, ry, (c1 - c0) as f32 * adv, lh), bg);
                }
                c0 = c1;
            }
            // Selection.
            if let Some((a, b)) = sel {
                if id >= a.0 && id <= b.0 {
                    let from = if id == a.0 { a.1 } else { 0 };
                    let to = if id == b.0 { b.1 + 1 } else { cols };
                    if to > from {
                        gfx.fill(Rect::new(grid.x + from as f32 * adv, ry, (to - from) as f32 * adv, lh), t.selection);
                    }
                }
            }
            // Text: runs of one style; anything outside the mono font's
            // comfort zone is placed on its own cell so columns never drift.
            let mut run = String::new();
            let mut run_start = 0;
            let mut run_style: Option<(Color, u8)> = None;
            let flush = |run: &mut String, start: usize, style: Option<(Color, u8)>| {
                if let Some((fg, flags)) = style {
                    if !run.trim_end().is_empty() || flags & screen::UNDERLINE != 0 {
                        let u: Vec<u16> = run.encode_utf16().collect();
                        if let Some(layout) = gfx.term_layout(&u) {
                            gfx.style_layout(&layout, u.len() as u32, flags & screen::BOLD != 0, flags & screen::ITALIC != 0, flags & screen::UNDERLINE != 0, flags & screen::STRIKE != 0);
                            gfx.draw_layout(&layout, grid.x + start as f32 * adv, ry, fg);
                        }
                    }
                }
                run.clear();
            };
            for (c, cell) in cells.iter().enumerate() {
                if cell.c == '\0' {
                    continue;
                }
                let (fg, _) = cell_colors(cell, &t, &palette, surface);
                let style = (fg, cell.a.flags & (screen::BOLD | screen::ITALIC | screen::UNDERLINE | screen::STRIKE));
                let cell_r = Rect::new(grid.x + c as f32 * adv, ry, adv, lh);
                if cell.a.flags & screen::HIDDEN != 0 {
                    flush(&mut run, run_start, run_style);
                    run_style = None;
                    continue;
                }
                if draw_glyph(gfx, cell.c, cell_r, fg) {
                    flush(&mut run, run_start, run_style);
                    run_style = None;
                    continue;
                }
                let simple = (cell.c as u32) < 0x2000 && term::screen::char_width(cell.c) == 1;
                if !simple {
                    flush(&mut run, run_start, run_style);
                    run_style = None;
                    let w = term::screen::char_width(cell.c).max(1);
                    let u: Vec<u16> = cell.c.to_string().encode_utf16().collect();
                    let pua = matches!(cell.c as u32, 0xE000..=0xF8FF | 0xF0000..=0x10FFFF);
                    let layout = if pua { gfx.term_symbol(&u).or_else(|| gfx.term_layout(&u)) } else { gfx.term_layout(&u) };
                    if let Some(layout) = layout {
                        gfx.style_layout(&layout, u.len() as u32, style.1 & screen::BOLD != 0, false, false, false);
                        // Center fallback glyphs in their cells.
                        let mut m = Default::default();
                        let gw = unsafe { layout.GetMetrics(&mut m).map(|_| m.width).unwrap_or(adv) };
                        let dx = ((w as f32 * adv - gw) / 2.0).max(0.0);
                        gfx.draw_layout(&layout, cell_r.x + dx, ry, fg);
                    }
                    continue;
                }
                if run_style != Some(style) {
                    flush(&mut run, run_start, run_style);
                    run_style = Some(style);
                    run_start = c;
                }
                run.push(cell.c);
            }
            flush(&mut run, run_start, run_style);

            // Shell integration: each prompt line opens a block. A square in
            // the margin (ok / failed / running) and the command's time and
            // exit code in a chip at the right; the row itself is tinted.
            if let Some(m) = line.mark {
                let sq = match m.exit {
                    Some(0) => t.git_added,
                    Some(_) => t.danger,
                    None => t.text_dim.alpha(0.7),
                };
                // A slim bar the full height of the row, flush with the tint's left edge.
                gfx.fill(Rect::new(body.x + TINT_INSET, ry, 3.0, lh), sq);
                let mut parts: Vec<String> = Vec::new();
                if let Some(ms) = m.ms.filter(|ms| *ms >= 250) {
                    parts.push(fmt_ms(ms));
                }
                if let Some(code) = m.exit.filter(|c| *c != 0) {
                    parts.push(format!("exit {code}"));
                }
                if !parts.is_empty() {
                    let label = parts.join("  ·  ");
                    let w = gfx.measure(&label, Font::UiSmall) + 16.0;
                    let used = cells.iter().rposition(|c| c.c != ' ' && c.c != '\0').map(|c| c + 1).unwrap_or(0) as f32 * adv;
                    let cr = Rect::new(body.right() - TINT_INSET - 3.0 - w, ry + 1.0, w, lh - 2.0);
                    if grid.x + used + 12.0 < cr.x {
                        let failed = m.exit.map(|c| c != 0).unwrap_or(false);
                        gfx.sketch_rect(cr, if failed { t.danger.alpha(0.6) } else { t.border_strong }, 1.0, (id % 89) as u32);
                        gfx.text(&label, Font::UiSmall, cr, if failed { t.danger } else { t.text_dim }, Align::Center);
                    }
                }
            }
        }
        // Cursor: an accent block / bar / underline; hollow when unfocused.
        if s.scroll == 0 && s.screen.cursor_visible && s.exited.is_none() {
            let (cx, cy) = (s.screen.x.min(cols - 1), s.screen.y);
            let r = Rect::new(grid.x + cx as f32 * adv, grid.y + cy as f32 * lh, adv, lh);
            if !focused {
                gfx.outline(r, t.accent.alpha(0.7));
            } else {
                match s.screen.cursor_shape {
                    CursorShape::Block => {
                        gfx.fill(r, t.accent);
                        let cell = s.screen.line(cy).cells.get(cx).copied();
                        if let Some(cell) = cell.filter(|c| c.c != ' ' && c.c != '\0') {
                            let u: Vec<u16> = cell.c.to_string().encode_utf16().collect();
                            if !draw_glyph(gfx, cell.c, r, t.accent_text) {
                                if let Some(layout) = gfx.term_layout(&u) {
                                    gfx.draw_layout(&layout, r.x, r.y, t.accent_text);
                                }
                            }
                        }
                    }
                    CursorShape::Bar => gfx.fill(Rect::new(r.x, r.y + 2.0, 2.0, lh - 4.0), t.accent),
                    CursorShape::Underline => gfx.fill(Rect::new(r.x, r.bottom() - 2.0, adv, 2.0), t.accent),
                }
            }
        }
        gfx.pop_clip();

        // Scrollbar while reading history.
        let total = s.screen.scrollback.len() + rows;
        if s.scroll > 0 && total > rows {
            let track = Rect::new(body.right() - 7.0, body.y + 8.0, 3.0, body.h - 16.0);
            let h = (track.h * rows as f32 / total as f32).max(24.0);
            let top_frac = first as f32 / (total - rows) as f32;
            gfx.fill(Rect::new(track.x, track.y + (track.h - h) * top_frac, 3.0, h), t.accent.alpha(0.6));
            let label = format!("↓  {} lines below", s.scroll);
            let w = gfx.measure(&label, Font::UiSmall) + 20.0;
            let r = Rect::new(body.right() - w - 16.0, body.bottom() - 34.0, w, 22.0);
            let hot = hovered(r);
            gfx.fill(r, if hot { t.hover } else { t.editor_bg });
            gfx.sketch_rect(r, t.accent.alpha(0.6), 1.0, 74);
            gfx.text(&label, Font::UiSmall, r, if hot { t.text } else { t.accent }, Align::Center);
            hits.push((r, Target::TermLive));
        }

        // Exited / failed: a note at the bottom of the box.
        if let Some(code) = s.exited {
            let label = match &s.error {
                Some(e) => format!("Couldn't start {}: {}  ·  Enter retries", s.shell, e.trim()),
                None => format!("{} exited (code {code})  ·  Enter restarts  ·  Ctrl+Shift+W closes", s.shell),
            };
            let w = (gfx.measure(&label, Font::UiSmall) + 30.0).min(body.w - 32.0);
            let r = Rect::new(body.x + (body.w - w) / 2.0, body.bottom() - 36.0, w, 24.0);
            gfx.fill(r, t.editor_bg);
            gfx.sketch_rect(r, if s.error.is_some() { t.danger.alpha(0.7) } else { t.border_strong }, 1.0, 75);
            gfx.fill(Rect::new(r.x + 10.0, r.y + 11.0, 5.0, 5.0), if s.error.is_some() { t.danger } else { t.text_dim });
            gfx.text(&label, Font::UiSmall, Rect::new(r.x + 20.0, r.y, r.w - 26.0, r.h), t.text_muted, Align::Left);
        }
        self.hits.extend(hits);
    }
}

fn fmt_ms(ms: u32) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.1} s", ms as f32 / 1000.0)
    } else {
        format!("{}m {:02}s", ms / 60_000, (ms / 1000) % 60)
    }
}

const PAD_X: f32 = 14.0;
/// Prompt-row tint: spans the body edge to edge (the margin square sits on it).
const TINT_INSET: f32 = 0.0;
const PAD_Y: f32 = 10.0;

fn term_body(area: Rect) -> Rect {
    let top = area.y + 8.0 + 26.0 + 12.0;
    Rect::new(area.x + 24.0, top, (area.w - 48.0).max(60.0), (area.bottom() - top - 10.0).max(60.0))
}

/// Session chip text: the program's title if it set one, else the shell.
/// A hidden session in the "+N" menu: its label, folder and state.
pub(super) fn session_menu_label(s: &Shell) -> String {
    let dir = s.screen.cwd.clone().unwrap_or_else(|| s.cwd.clone());
    let state = if s.exited.is_some() {
        "  ·  exited"
    } else if s.unseen {
        "  ·  new output"
    } else {
        ""
    };
    format!("{}  ·  {}{state}", session_label(s), tidy_path(&dir))
}

fn session_label(s: &Shell) -> String {
    let t = s.screen.title.trim();
    let looks_like_path = t.contains('\\') || t.to_lowercase().ends_with(".exe");
    let label = if t.is_empty() || looks_like_path { s.shell.clone() } else { t.to_string() };
    if label.chars().count() > 28 {
        label.chars().take(27).collect::<String>() + "…"
    } else {
        label
    }
}

/// `C:\Users\me\code\app` → `~\code\app`.
fn tidy_path(p: &Path) -> String {
    let s = p.display().to_string();
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let home = home.to_string_lossy().to_string();
        if let Some(rest) = s.strip_prefix(&home) {
            return format!("~{rest}");
        }
    }
    s
}

/// Foreground and (non-default) background of a cell.
fn cell_colors(cell: &Cell, t: &Theme, palette: &[Color; 16], surface: Color) -> (Color, Option<Color>) {
    let resolve = |c: Col| -> Option<Color> {
        match c {
            Col::Default => None,
            Col::Idx(n) if n < 16 => Some(palette[n as usize]),
            Col::Idx(n) if n < 232 => {
                let i = n - 16;
                let v = |k: u8| if k == 0 { 0u32 } else { 55 + 40 * k as u32 };
                Some(rgb((v(i / 36) << 16) | (v((i / 6) % 6) << 8) | v(i % 6)))
            }
            Col::Idx(n) => {
                let g = 8 + 10 * (n as u32 - 232);
                Some(rgb((g << 16) | (g << 8) | g))
            }
            Col::Rgb(r, g, b) => Some(rgb(((r as u32) << 16) | ((g as u32) << 8) | b as u32)),
        }
    };
    let a = cell.a;
    let mut fg = resolve(a.fg).unwrap_or(t.editor_fg);
    let mut bg = resolve(a.bg);
    if a.flags & screen::INVERSE != 0 {
        let old_fg = fg;
        fg = bg.unwrap_or(surface);
        bg = Some(old_fg);
    }
    // Prompts themed for dark backgrounds stay readable on light ones
    // (and vice versa): too-close colors lean toward the text color.
    fg = readable(fg, bg.unwrap_or(surface), t.editor_fg);
    if a.flags & screen::DIM != 0 {
        fg = fg.alpha(0.6);
    }
    (fg, bg)
}

fn luminance(c: Color) -> f32 {
    let ch = |v: u32| {
        let s = (v & 0xFF) as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(c.0 >> 24) + 0.7152 * ch(c.0 >> 16) + 0.0722 * ch(c.0 >> 8)
}

fn contrast(a: Color, b: Color) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn readable(fg: Color, bg: Color, text: Color) -> Color {
    const MIN: f32 = 2.4;
    if contrast(fg, bg) >= MIN {
        return fg;
    }
    let mix = |t: f32| {
        let ch = |shift: u32| {
            let (a, b) = (((fg.0 >> shift) & 0xFF) as f32, ((text.0 >> shift) & 0xFF) as f32);
            ((a + (b - a) * t).round() as u32) << shift
        };
        Color(ch(24) | ch(16) | ch(8) | (fg.0 & 0xFF))
    };
    [0.3, 0.5, 0.7, 1.0].into_iter().map(mix).find(|c| contrast(*c, bg) >= MIN).unwrap_or(text)
}

/// The 16 ANSI colors, tuned per theme.
fn ansi_palette(t: &Theme) -> [Color; 16] {
    let hex: [u32; 16] = match t.name {
        crate::ui::theme::ThemeName::Light => [
            0x24292F, 0xCF222E, 0x116329, 0x9A6700, 0x0550AE, 0x8250DF, 0x1B7C83, 0x6E7781, 0x57606A, 0xA40E26, 0x1A7F37, 0x633C01, 0x218BFF, 0xA475F9, 0x3192AA, 0x8C959F,
        ],
        crate::ui::theme::ThemeName::Rose => [
            0x3A2230, 0xFF7A8A, 0x9CC9A4, 0xF5C27A, 0xB4A8F0, 0xF28DB2, 0x9ED6D0, 0xEBCFD9, 0x8C6476, 0xFF9CAA, 0xB8E0BE, 0xFFD9A0, 0xCFC4FA, 0xFFB8D0, 0xBDE8E2, 0xFBEFF3,
        ],
        _ => [
            0x2E2E2E, 0xF87171, 0x8FD18B, 0xE8B84A, 0x87B1F6, 0xCBA6F7, 0x7DCFD0, 0xCACCCA, 0x6B6B6B, 0xFF9494, 0xB9F0B0, 0xFACC15, 0xA9C8FA, 0xDCC2FA, 0xA2E4E4, 0xF2F2F2,
        ],
    };
    hex.map(rgb)
}

/// Box-drawing and block characters as strokes / fills that span the
/// whole cell, so frames join across rows. False: not one of ours.
fn draw_glyph(gfx: &crate::gfx::Gfx, c: char, r: Rect, color: Color) -> bool {
    let u = c as u32;
    if !(0x2500..=0x259F).contains(&u) {
        return false;
    }
    // Blocks.
    let fill = |x: f32, y: f32, w: f32, h: f32, a: f32| gfx.fill(Rect::new(r.x + x * r.w, r.y + y * r.h, w * r.w, h * r.h), color.alpha(a));
    match c {
        '█' => return { fill(0.0, 0.0, 1.0, 1.0, 1.0); true },
        '▀' => return { fill(0.0, 0.0, 1.0, 0.5, 1.0); true },
        '▄' => return { fill(0.0, 0.5, 1.0, 0.5, 1.0); true },
        '▌' => return { fill(0.0, 0.0, 0.5, 1.0, 1.0); true },
        '▐' => return { fill(0.5, 0.0, 0.5, 1.0, 1.0); true },
        '░' => return { fill(0.0, 0.0, 1.0, 1.0, 0.25); true },
        '▒' => return { fill(0.0, 0.0, 1.0, 1.0, 0.5); true },
        '▓' => return { fill(0.0, 0.0, 1.0, 1.0, 0.75); true },
        '▔' => return { fill(0.0, 0.0, 1.0, 0.125, 1.0); true },
        '▁'..='▇' => {
            let n = (u - 0x2580) as f32 / 8.0;
            fill(0.0, 1.0 - n, 1.0, n, 1.0);
            return true;
        }
        _ => {}
    }
    // Lines: arms (up, down, left, right); 1 light, 2 heavy, 3 double.
    let arms: (u8, u8, u8, u8) = match c {
        '─' | '╌' | '┄' | '┈' => (0, 0, 1, 1),
        '━' | '╍' | '┅' | '┉' => (0, 0, 2, 2),
        '│' | '╎' | '┆' | '┊' => (1, 1, 0, 0),
        '┃' | '╏' | '┇' | '┋' => (2, 2, 0, 0),
        '┌' => (0, 1, 0, 1),
        '┐' => (0, 1, 1, 0),
        '└' => (1, 0, 0, 1),
        '┘' => (1, 0, 1, 0),
        '├' => (1, 1, 0, 1),
        '┤' => (1, 1, 1, 0),
        '┬' => (0, 1, 1, 1),
        '┴' => (1, 0, 1, 1),
        '┼' => (1, 1, 1, 1),
        '┏' => (0, 2, 0, 2),
        '┓' => (0, 2, 2, 0),
        '┗' => (2, 0, 0, 2),
        '┛' => (2, 0, 2, 0),
        '┣' => (2, 2, 0, 2),
        '┫' => (2, 2, 2, 0),
        '┳' => (0, 2, 2, 2),
        '┻' => (2, 0, 2, 2),
        '╋' => (2, 2, 2, 2),
        '═' => (0, 0, 3, 3),
        '║' => (3, 3, 0, 0),
        '╔' => (0, 3, 0, 3),
        '╗' => (0, 3, 3, 0),
        '╚' => (3, 0, 0, 3),
        '╝' => (3, 0, 3, 0),
        '╠' => (3, 3, 0, 3),
        '╣' => (3, 3, 3, 0),
        '╦' => (0, 3, 3, 3),
        '╩' => (3, 0, 3, 3),
        '╬' => (3, 3, 3, 3),
        '╴' => (0, 0, 1, 0),
        '╵' => (1, 0, 0, 0),
        '╶' => (0, 0, 0, 1),
        '╷' => (0, 1, 0, 0),
        '╭' | '╮' | '╯' | '╰' => {
            // Rounded corner: arms into a quarter circle.
            let cx = (r.x + r.w / 2.0).floor() + 0.5;
            let cy = (r.y + r.h / 2.0).floor() + 0.5;
            let (dh, dv) = match c {
                '╭' => (1.0, 1.0),
                '╮' => (-1.0, 1.0),
                '╯' => (-1.0, -1.0),
                _ => (1.0, -1.0),
            };
            let rad = (r.w / 2.0).min(r.h / 2.0);
            let vy_edge = if dv > 0.0 { r.bottom() } else { r.y };
            let hx_edge = if dh > 0.0 { r.right() } else { r.x };
            gfx.line(cx, vy_edge, cx, cy + dv * rad, color, 1.0);
            gfx.line(cx + dh * rad, cy, hx_edge, cy, color, 1.0);
            let (ox, oy) = (cx + dh * rad, cy + dv * rad);
            let mut prev = (cx, cy + dv * rad);
            for k in 1..=6 {
                let a = k as f32 / 6.0 * std::f32::consts::FRAC_PI_2;
                let p = (ox - dh * rad * a.cos(), oy - dv * rad * a.sin());
                gfx.line(prev.0, prev.1, p.0, p.1, color, 1.0);
                prev = p;
            }
            return true;
        }
        _ => return false,
    };
    let cx = (r.x + r.w / 2.0).floor() + 0.5;
    let cy = (r.y + r.h / 2.0).floor() + 0.5;
    let stroke = |w: u8, x0: f32, y0: f32, x1: f32, y1: f32, vertical: bool| match w {
        1 => gfx.line(x0, y0, x1, y1, color, 1.0),
        2 => gfx.line(x0, y0, x1, y1, color, 2.0),
        3 => {
            let (ox, oy) = if vertical { (1.5, 0.0) } else { (0.0, 1.5) };
            gfx.line(x0 - ox, y0 - oy, x1 - ox, y1 - oy, color, 1.0);
            gfx.line(x0 + ox, y0 + oy, x1 + ox, y1 + oy, color, 1.0);
        }
        _ => {}
    };
    let (up, down, left, right) = arms;
    // Arms overlap the center by half a stroke so corners close.
    stroke(up, cx, r.y, cx, cy + 0.5, true);
    stroke(down, cx, cy - 0.5, cx, r.bottom(), true);
    stroke(left, r.x, cy, cx + 0.5, cy, false);
    stroke(right, cx - 0.5, cy, r.right(), cy, false);
    true
}
