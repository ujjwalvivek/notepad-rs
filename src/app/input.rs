//! Input routing: keyboard (prompt → menu → command bar → find → keymap →
//! editor) and mouse (hit regions from the last frame).

use windows::Win32::UI::Input::KeyboardAndMouse::*;

use super::commands::{self, Command};
use super::*;
use crate::platform::window::{Button, Host, Mods};
use crate::text::buffer::Selection;
use crate::ui::input::InputKey;

impl App {
    // ------------------------------------------------------------ keyboard

    pub(super) fn on_key(&mut self, host: &mut Host, vk: u16, mods: Mods) -> bool {
        let k = VIRTUAL_KEY(vk);
        // Keys move the caret / view directly: drop any wheel glide.
        self.motion.scroll_pending = 0.0;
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
        // The terminal takes nearly every key (Esc, F-keys, Ctrl+letters).
        if self.term_open && self.focus == Focus::Terminal && !self.alt_menu {
            if self.term_key(k, mods) {
                host.invalidate();
                return true;
            }
        }
        if k == VK_ESCAPE && (self.alt_menu || (self.rail_open && self.focus == Focus::Editor && self.bar.is_none())) {
            self.alt_menu = false;
            self.rail_open = false;
            host.invalidate();
            return true;
        }
        if self.alt_menu && matches!(k, VK_DOWN | VK_RETURN | VK_LEFT | VK_RIGHT) {
            self.open_bar_menu(0);
            host.invalidate();
            return true;
        }
        if self.picker.is_some() && self.focus == Focus::Picker {
            if self.picker_key(host, k, mods) {
                host.invalidate();
                return true;
            }
        }
        if self.agent_open && self.focus == Focus::Agent {
            if self.agent_key(host, k, mods) {
                host.invalidate();
                return true;
            }
        }
        if self.git.is_some() && self.focus == Focus::Git {
            if self.git_key(host, k, mods) {
                host.invalidate();
                return true;
            }
        }
        // Focused text inputs get first pick.
        match self.focus {
            Focus::Bar => {
                let consumed = self.bar_key(host, k, mods);
                host.invalidate();
                if consumed {
                    return true;
                }
            }
            Focus::RailFilter => {
                let handled = match k {
                    VK_ESCAPE => {
                        self.rail_filter.set("");
                        self.focus = Focus::Editor;
                        true
                    }
                    VK_RETURN => {
                        self.rail_filter_open();
                        true
                    }
                    _ => match self.rail_filter.key(self.hwnd, vk, mods) {
                        InputKey::Changed => {
                            self.rail_scroll = 0.0;
                            self.tree_scroll = 0.0;
                            true
                        }
                        InputKey::Handled => true,
                        InputKey::Ignored => false,
                    },
                };
                if handled {
                    self.bump_caret(host);
                    host.invalidate();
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
            Focus::Editor | Focus::Picker | Focus::Git | Focus::Agent | Focus::Terminal => {}
        }
        if self.focus == Focus::Editor && k == VK_RETURN && self.docs[self.active].results.is_some() {
            self.open_result();
            host.invalidate();
            return true;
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
            VK_ESCAPE => {
                self.menu = None;
                self.alt_menu = false;
            }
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
                    self.alt_menu = false;
                    self.exec(host, cmd);
                }
            }
            _ => return false,
        }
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
        if self.docs[i].read_only() && matches!(k, VK_BACK | VK_DELETE | VK_RETURN | VK_TAB) {
            return true;
        }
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

    pub(super) fn on_char(&mut self, host: &mut Host, c: char) {
        if self.prompt.is_some() || self.menu.is_some() {
            return;
        }
        match self.focus {
            Focus::Bar => {
                if let Some(bar) = &mut self.bar {
                    bar.input.char(c);
                }
                self.refilter_bar();
            }
            Focus::Picker => self.picker_char(c),
            Focus::Git => self.git_char(c),
            Focus::Agent => self.agent_char(c),
            Focus::Terminal => self.term_char(c),
            Focus::RailFilter => {
                self.rail_filter.char(c);
                self.rail_scroll = 0.0;
                self.tree_scroll = 0.0;
            }
            Focus::Find => {
                self.find.query.char(c);
                self.search_incremental();
            }
            Focus::Replace => self.find.replacement.char(c),
            Focus::Editor if self.docs[self.active].read_only() => {}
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

    pub(super) fn on_mouse_down(&mut self, host: &mut Host, x: f32, y: f32, button: Button, mods: Mods, clicks: u32) {
        let target = self.target_at(x, y);
        self.motion.scroll_pending = 0.0;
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
                    self.alt_menu = false;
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
                    self.alt_menu = false;
                    return;
                }
            }
        }
        if self.alt_menu && !matches!(target, Some(Target::MenuBar(_))) {
            self.alt_menu = false;
        }
        if self.bar.is_some() {
            match target {
                Some(Target::BarItem(k)) => {
                    if let Some(item) = self.bar.as_ref().and_then(|b| b.items.get(k).cloned()) {
                        self.bar_run(host, item);
                    }
                    return;
                }
                Some(Target::BarInput) => {
                    if let Some(bar) = &mut self.bar {
                        bar.input.click(x, mods.shift, clicks);
                    }
                    return;
                }
                Some(Target::BarPanel) => return,
                _ => self.close_bar(),
            }
        }
        // Clicking the canvas dismisses a floating rail.
        if self.rail_open && !self.rail_pinned && x > RAIL_W {
            self.rail_open = false;
        }
        let Some(target) = target else { return };
        if self.term_open
            && matches!(target, Target::TermPage | Target::TermTab(_) | Target::TermTabClose(_) | Target::TermNew | Target::TermMore | Target::TermClose | Target::TermLive | Target::TermCwd)
        {
            if matches!(button, Button::Left | Button::Right) {
                self.term_click(host, target, x, y, clicks, button == Button::Right);
            }
            host.invalidate();
            return;
        }
        if self.agent_open
            && matches!(
                target,
                Target::AgentPage | Target::AgentInput | Target::AgentSend | Target::AgentContext | Target::AgentClose | Target::AgentNew
                    | Target::AgentSwitch | Target::AgentOption(..) | Target::AgentAuth(_) | Target::AgentLink(_) | Target::AgentDiff(..)
                    | Target::AgentEdit(_) | Target::AgentKeep(_) | Target::AgentKeepAll | Target::AgentRevert(_) | Target::AgentReviewClose
                    | Target::AgentPopup(_) | Target::AgentChipRemove(_) | Target::AgentAttach | Target::AgentSlash | Target::AgentCommand(_)
                    | Target::AgentCopy(_) | Target::AgentCopyCode(..) | Target::AgentToggle(_) | Target::AgentPicker(_) | Target::AgentThread(_) | Target::AgentThreadClose(_) | Target::AgentPast(_) | Target::AgentPastToggle | Target::AgentPastMore | Target::AgentThreadsMore | Target::AgentPastDelete(_) | Target::AgentThreadDelete(_)
                    | Target::AgentMenuItem(_) | Target::AgentSelToggle | Target::AgentGroup(_) | Target::AgentCommandsToggle
            )
        {
            if button == Button::Left {
                self.focus = Focus::Agent;
                self.agent_click(host, target, x, y, clicks, mods.shift);
            }
            return;
        }
        if self.git.is_some()
            && matches!(
                target,
                Target::GitPage | Target::GitRow(_) | Target::GitStage(_) | Target::GitStageAll(_) | Target::GitMessage | Target::GitCommit
                    | Target::GitPull | Target::GitPush | Target::GitRefresh | Target::GitBranch | Target::GitBranchInput
                    | Target::GitBranchItem(_) | Target::GitBranchCreate | Target::GitOpenFile | Target::GitClose | Target::GitDiff | Target::GitTab(_) | Target::GitCommitRow(_) | Target::GitCommitBack
            )
        {
            if button == Button::Left {
                self.focus = Focus::Git;
                self.git_click(target, x, clicks, mods.shift);
            }
            return;
        }
        if self.picker.is_some() {
            if matches!(
                target,
                Target::PickerRow(_) | Target::PickerPlace(_) | Target::PickerCrumb(_) | Target::PickerUp | Target::PickerBack
                    | Target::PickerInput | Target::PickerConfirm | Target::PickerCancel | Target::PickerPage
            ) {
                if button == Button::Left {
                    self.focus = Focus::Picker;
                    self.picker_click(host, target, x, clicks, mods.shift);
                }
                return;
            }
        }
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
            (Target::Crumb, Button::Left) => self.rail_open = !self.rail_open,
            (Target::PaneClose(other), Button::Left) => self.close_pane(other),
            (Target::CmdPill, Button::Left) => self.open_bar(""),
            (Target::RailPin, Button::Left) => self.exec(host, Command::ToggleRail),
            (Target::RailRecent(k), Button::Left) => {
                if k < self.closed.len() {
                    let p = self.closed.remove(k);
                    self.open_path(&p);
                }
            }
            (Target::RailPanel | Target::FindPanel, _) => {}
            (Target::Unsplit, Button::Left) => self.close_pane(true),
            (Target::RailSection(0), Button::Left) => self.open_collapsed = !self.open_collapsed,
            (Target::RailSection(_), Button::Left) => self.folder_collapsed = !self.folder_collapsed,
            (Target::CloseFolder, Button::Left) => {
                self.folder = None;
                self.schedule_persist(host);
            }
            (Target::RailOpenFolder, Button::Left) => self.exec(host, Command::OpenFolder),
            (Target::RailFilter, Button::Left) => {
                self.focus = Focus::RailFilter;
                self.rail_filter.click(x, mods.shift, clicks);
            }
            (Target::PreviewToggle, Button::Left) => self.exec(host, Command::ToggleMarkdownPreview),
            (Target::PreviewClose, Button::Left) => self.md_preview = false,
            (Target::Preview, _) => {}
            (Target::PreviewLink(i), Button::Left) => {
                if let Some(url) = self.preview_links.get(i).cloned() {
                    self.open_link(&url);
                }
            }
            (Target::TreeTerminal(k), Button::Left) => {
                if let Some(row) = k.checked_sub(self.tree_first).and_then(|j| self.tree_rows.get(j)).cloned() {
                    self.open_terminal(Some(row.path));
                }
            }
            (Target::TreeRow(k), Button::Left) => {
                if let Some(row) = k.checked_sub(self.tree_first).and_then(|j| self.tree_rows.get(j)).cloned() {
                    if row.is_dir {
                        if let Some(tree) = &mut self.folder {
                            tree.toggle(&row.path);
                        }
                    } else {
                        self.close_terminal();
                        self.open_path(&row.path);
                        self.focus = Focus::Editor;
                        if !self.rail_pinned {
                            self.rail_open = false;
                        }
                        self.schedule_persist(host);
                    }
                }
            }
            (Target::WelcomeAction(k), Button::Left) => {
                if let Some((_, _, cmd)) = super::welcome::ACTIONS.get(k) {
                    self.exec(host, *cmd);
                }
            }
            (Target::Tab(t), Button::Left) => {
                // A file showing in the other pane: focus that pane rather
                // than loading it into this one too.
                let in_other = self.split.as_ref().map(|s| s.other == self.docs[t].id).unwrap_or(false) && t != self.active;
                if in_other {
                    self.focus_other_pane();
                } else {
                    self.active = t;
                }
                self.tab_drag = Some((t, y, false));
                host.capture();
                self.close_terminal();
                self.focus = Focus::Editor;
                if self.find.open {
                    self.run_search();
                }
            }
            (Target::TabClose(t), Button::Left) => self.request_close_tab(host, t),
            (Target::NewTab, Button::Left) => {
                self.new_tab();
                if !self.rail_pinned {
                    self.rail_open = false;
                }
            }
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
                if clicks == 2 && self.docs[i].results.is_some() {
                    self.docs[i].editor.mouse_up();
                    self.open_result();
                    return;
                }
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
            (Target::Status(StatusItem::Info), _) => {}
            (Target::Status(StatusItem::Follow), Button::Left) => self.exec(host, Command::ToggleFollow),
            (Target::Status(StatusItem::Branch), Button::Left) => self.toggle_git(),
            (Target::Status(StatusItem::Agent), Button::Left) => self.toggle_agent(),
            (Target::Status(StatusItem::Terminal), Button::Left) => self.toggle_terminal(),
            (Target::Status(item), Button::Left) => self.open_menu(MenuKind::Status(item), (x, y), true),
            _ => {}
        }
    }

    pub(super) fn on_mouse_move(&mut self, host: &mut Host, x: f32, y: f32) {
        self.mouse = Some((x, y));
        if self.term.selecting {
            self.term_drag(x, y);
            host.invalidate();
            return;
        }
        if self.divider_drag {
            let a = self.content_rect();
            // Ratio is the left pane's share.
            let frac = ((x - a.x) / a.w.max(1.0)).clamp(0.15, 0.85);
            match &mut self.split {
                Some(sp) => sp.ratio = frac,
                None => self.preview_ratio = frac,
            }
            host.invalidate();
            return;
        }
        if !self.rail_pinned && self.tab_drag.is_none() && self.bar.is_none() && self.prompt.is_none() {
            // Zen-style: the hidden rail slides in at the very left edge
            // and leaves once the pointer moves well past it.
            // A short dwell keeps a quick swipe (or a resize grab) from
            // popping it open.
            let at_edge = x <= RAIL_EDGE && y > HEADER_H * 0.5;
            if !self.rail_open && at_edge {
                if !self.rail_dwell {
                    self.rail_dwell = true;
                    host.set_timer(TIMER_RAIL_DWELL, 140);
                }
            } else if !at_edge {
                self.rail_dwell = false;
            }
            if self.rail_open && x > RAIL_W + 36.0 && self.menu.is_none() && self.focus != Focus::RailFilter {
                self.rail_open = false;
                host.invalidate();
            }
        }
        if let Some((from, press_y, moved)) = self.tab_drag {
            if !moved && (y - press_y).abs() < 5.0 {
                return;
            }
            self.tab_drag = Some((from, press_y, true));
            let over = if x < RAIL_W {
                self.hits.iter().find_map(|(r, t)| match t {
                    Target::Tab(k) if y >= r.y && y < r.bottom() => Some(*k),
                    _ => None,
                })
            } else {
                None
            };
            if x > RAIL_W + 24.0 && !self.rail_pinned {
                // Dragging out onto the canvas: get the floating rail out of the way.
                self.rail_open = false;
            }
            if let Some(to) = over.filter(|to| *to != from && *to < self.docs.len()) {
                let doc = self.docs.remove(from);
                self.docs.insert(to, doc);
                self.active = to;
                self.tab_drag = Some((to, press_y, true));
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
        if let Some(Target::BarItem(k)) = target {
            if let Some(bar) = &mut self.bar {
                if bar.selected != k {
                    bar.selected = k;
                    host.invalidate();
                }
            }
        }
        let gutter_change = target == Some(Target::Editor) && {
            let ed = &self.docs[self.active].editor;
            let in_gutter = x < ed.view.text_x;
            in_gutter != ed.view.hover_gutter || ed.view.track.contains(x, y) != ed.view.hover_thumb
        };
        // The agent page shows hover-only copy buttons over plain text.
        if target != self.hover || gutter_change || self.agent_open {
            self.hover = target;
            host.invalidate();
        }
    }

    pub(super) fn on_mouse_up(&mut self, host: &mut Host) {
        if self.term_mouse_up() {
            host.release_capture();
            host.invalidate();
        }
        if let Some((index, _, moved)) = self.tab_drag.take() {
            host.release_capture();
            let (mx, _) = self.mouse.unwrap_or((0.0, 0.0));
            if moved && mx > RAIL_W.max(self.content_rect().x) && index < self.docs.len() {
                // Dropped on the canvas: into the pane under the pointer
                // (no split yet: open one on the right).
                match self.drop_target() {
                    Some(DropTarget::Focused) => self.active = index,
                    _ => self.open_in_other_pane(index),
                }
                if !self.rail_pinned {
                    self.rail_open = false;
                }
            } else if !moved && !self.rail_pinned {
                // Picked a file: the floating rail gets out of the way.
                self.rail_open = false;
            }
            self.schedule_persist(host);
            host.invalidate();
        }
        if self.divider_drag {
            self.divider_drag = false;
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

    pub(super) fn on_wheel(&mut self, host: &mut Host, x: f32, y: f32, dx: f32, dy: f32, mods: Mods) {
        let target = self.target_at(x, y);
        if let Some(bar) = &mut self.bar {
            let n = bar.items.len();
            if dy < 0.0 {
                bar.selected = (bar.selected + 3).min(n.saturating_sub(1));
            } else {
                bar.selected = bar.selected.saturating_sub(3);
            }
            host.invalidate();
            return;
        }
        match target {
            Some(Target::PickerRow(_) | Target::PickerPage) => self.picker_wheel(dy),
            Some(t @ (Target::GitRow(_) | Target::GitStage(_) | Target::GitDiff | Target::GitPage | Target::GitCommitRow(_))) => self.git_wheel(Some(t), dy),
            Some(
                Target::AgentPage | Target::AgentInput | Target::AgentLink(_) | Target::AgentOption(..) | Target::AgentDiff(..) | Target::AgentCopy(_)
                | Target::AgentCopyCode(..) | Target::AgentToggle(_) | Target::AgentGroup(_) | Target::AgentThread(_) | Target::AgentThreadClose(_)
                | Target::AgentPast(_) | Target::AgentPastToggle | Target::AgentPastMore | Target::AgentThreadsMore | Target::AgentCommand(_) | Target::AgentEdit(_),
            ) => self.agent_wheel(x, y, dy),
            Some(Target::TermPage | Target::TermLive) => self.term_wheel(dy),
            Some(Target::TreeRow(_) | Target::TreeTerminal(_)) => {
                self.tree_scroll = (self.tree_scroll - dy * 3.0 * 26.0).max(0.0);
            }
            Some(Target::Tab(_) | Target::TabClose(_) | Target::NewTab | Target::RailPanel | Target::RailRecent(_) | Target::RailSection(_)) => {
                self.rail_scroll = (self.rail_scroll - dy * 3.0 * 30.0).max(0.0);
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
                } else if dy.abs() >= 0.99 {
                    // Mouse-wheel notches glide; touchpad deltas stay 1:1.
                    if self.motion.scroll_pending == 0.0 {
                        self.motion.last_frame = std::time::Instant::now();
                    }
                    self.motion.scroll_pending += -dy * 3.0 * gfx.line_h;
                } else {
                    ed.scroll_by(gfx, theme, -dy * 3.0 * gfx.line_h);
                }
            }
        }
        host.invalidate();
    }
}
