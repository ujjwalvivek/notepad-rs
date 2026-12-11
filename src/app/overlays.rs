//! Menus, find bar, command palette, go-to-line and the modal prompt.

use super::commands::{self, Command, Command::*};
use super::{App, Focus, Menu, MenuEntry, MenuKind, StatusItem, Target, TITLE_H};
use crate::gfx::{icons, Align, Font, Rect};
use crate::text::encoding::{Encoding, Eol};
use crate::text::syntax;

/// Menu bar: name + items (None = separator).
pub const MENU_BAR: &[(&str, &[Option<Command>])] = &[
    (
        "File",
        &[
            Some(NewTab),
            Some(Open),
            None,
            Some(Save),
            Some(SaveAs),
            Some(SaveAll),
            None,
            Some(ReopenClosed),
            Some(CloseTab),
            Some(CloseOtherTabs),
            None,
            Some(OpenSettingsFile),
            Some(ToggleRestoreSession),
            None,
            Some(Exit),
        ],
    ),
    (
        "Edit",
        &[
            Some(Undo),
            Some(Redo),
            None,
            Some(Cut),
            Some(Copy),
            Some(Paste),
            None,
            Some(Find),
            Some(Replace),
            Some(FindNext),
            Some(FindPrev),
            Some(GotoLine),
            None,
            Some(ToggleComment),
            Some(DuplicateLine),
            Some(DeleteLine),
            Some(MoveLineUp),
            Some(MoveLineDown),
            None,
            Some(UpperCase),
            Some(LowerCase),
            Some(TrimTrailing),
        ],
    ),
    (
        "Selection",
        &[
            Some(SelectAll),
            Some(SelectLine),
            None,
            Some(SelectNextOccurrence),
            Some(SelectAllOccurrences),
            Some(AddCaretAbove),
            Some(AddCaretBelow),
            None,
            Some(Indent),
            Some(Outdent),
        ],
    ),
    (
        "View",
        &[
            Some(CommandPalette),
            None,
            Some(ToggleWrap),
            Some(ToggleWhitespace),
            Some(ToggleTheme),
            None,
            Some(ZoomIn),
            Some(ZoomOut),
            Some(ZoomReset),
            None,
            Some(Fold),
            Some(Unfold),
            Some(FoldAll),
            Some(UnfoldAll),
            None,
            Some(ToggleBookmark),
            Some(NextBookmark),
            Some(PrevBookmark),
            None,
            Some(ToggleSplit),
            Some(FocusOtherPane),
            Some(NextTab),
            Some(PrevTab),
            None,
            Some(About),
        ],
    ),
];

const MENU_ITEM_H: f32 = 26.0;
const MENU_SEP_H: f32 = 9.0;

impl App {
    fn entry(&self, cmd: Command) -> MenuEntry {
        let ed = &self.docs[self.active].editor;
        let checked = match cmd {
            ToggleWrap => ed.wrap,
            ToggleWhitespace => self.settings.show_whitespace,
            ToggleRestoreSession => self.settings.restore_session,
            ToggleTheme => !self.settings.dark,
            _ => false,
        };
        let label = match cmd {
            ToggleTheme => "Light Theme".to_string(),
            _ => commands::info(cmd).map(|i| i.label.to_string()).unwrap_or_default(),
        };
        let hint = if cmd == Exit { "Alt+F4".to_string() } else { commands::key_hint(cmd) };
        MenuEntry { label, hint, cmd: Some(cmd), checked }
    }

    fn sep() -> MenuEntry {
        MenuEntry { label: String::new(), hint: String::new(), cmd: None, checked: false }
    }

    pub(super) fn open_bar_menu(&mut self, b: usize) {
        let items = MENU_BAR[b].1.iter().map(|c| c.map(|c| self.entry(c)).unwrap_or_else(App::sep)).collect();
        let anchor = self
            .hits
            .iter()
            .find(|(_, t)| *t == Target::MenuBar(b))
            .map(|(r, _)| (r.x, TITLE_H - 2.0))
            .unwrap_or((34.0, TITLE_H));
        self.menu = Some(Menu { kind: MenuKind::Bar(b), items, anchor, upward: false, hover: None });
    }

    pub(super) fn open_menu(&mut self, kind: MenuKind, anchor: (f32, f32), upward: bool) {
        let doc = &self.docs[self.active];
        let custom = |label: String, cmd: Command, checked: bool| MenuEntry { label, hint: String::new(), cmd: Some(cmd), checked };
        let items: Vec<MenuEntry> = match kind {
            MenuKind::Status(StatusItem::Language) => syntax::LANGS
                .iter()
                .map(|l| custom(l.name.to_string(), SetLanguage(l.id), l.id == doc.editor.lang.id))
                .collect(),
            MenuKind::Status(StatusItem::Indent) => {
                let ed = &doc.editor;
                vec![
                    custom("Spaces: 2".into(), SetIndent(false, 2), !ed.hard_tabs && ed.tab_size == 2),
                    custom("Spaces: 4".into(), SetIndent(false, 4), !ed.hard_tabs && ed.tab_size == 4),
                    custom("Spaces: 8".into(), SetIndent(false, 8), !ed.hard_tabs && ed.tab_size == 8),
                    App::sep(),
                    custom("Tabs (width 4)".into(), SetIndent(true, 4), ed.hard_tabs && ed.tab_size == 4),
                    custom("Tabs (width 8)".into(), SetIndent(true, 8), ed.hard_tabs && ed.tab_size == 8),
                ]
            }
            MenuKind::Status(StatusItem::Encoding) => {
                let mut v: Vec<MenuEntry> = Encoding::ALL
                    .iter()
                    .map(|e| custom(format!("Save with {}", e.label()), SetEncoding(*e), *e == doc.encoding))
                    .collect();
                if doc.path.is_some() {
                    v.push(App::sep());
                    v.extend(Encoding::ALL.iter().map(|e| custom(format!("Reopen with {}", e.label()), ReopenWithEncoding(*e), false)));
                }
                v
            }
            MenuKind::Status(StatusItem::Eol) => Eol::ALL
                .iter()
                .map(|e| {
                    let name = match e {
                        Eol::Crlf => "CRLF  (Windows)",
                        Eol::Lf => "LF  (Unix, macOS)",
                        Eol::Cr => "CR  (Classic Mac)",
                    };
                    custom(name.into(), SetEol(*e), *e == doc.eol)
                })
                .collect(),
            MenuKind::Status(_) => Vec::new(),
            MenuKind::Tab(_) => vec![
                self.entry(CloseTab),
                self.entry(CloseOtherTabs),
                self.entry(ReopenClosed),
                App::sep(),
                self.entry(Save),
                self.entry(SaveAs),
            ],
            MenuKind::Editor => vec![
                self.entry(Cut),
                self.entry(Copy),
                self.entry(Paste),
                App::sep(),
                self.entry(SelectAll),
                self.entry(SelectNextOccurrence),
                App::sep(),
                self.entry(ToggleComment),
                self.entry(ToggleBookmark),
                App::sep(),
                self.entry(CommandPalette),
            ],
            MenuKind::Bar(b) => return self.open_bar_menu(b),
        };
        if items.is_empty() {
            return;
        }
        self.menu = Some(Menu { kind, items, anchor, upward, hover: None });
    }

    fn button(&mut self, r: Rect, label: &str, font: Font, active: bool, target: Target) {
        let t = &self.theme;
        let hovered = self.mouse.map(|(x, y)| r.contains(x, y)).unwrap_or(false);
        if active {
            self.gfx.fill(r, t.accent.alpha(0.22));
        } else if hovered {
            self.gfx.fill(r, t.hover);
        }
        let color = if active { t.accent } else if hovered { t.text } else { t.text_muted };
        self.gfx.text(label, font, r, color, Align::Center);
        self.hits.push((r, target));
    }

    pub(super) fn paint_find_bar(&mut self, r: Rect) {
        let t = self.theme.clone();
        self.gfx.fill(r, t.editor_bg);
        self.gfx.fill(Rect::new(r.x, r.bottom() - 1.0, r.w, 1.0), t.border);
        let row_h = 26.0;
        let y = r.y + 6.0;
        let chevron = if self.find.replace { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT };
        self.button(Rect::new(8.0, y, 24.0, row_h), chevron, Font::IconSmall, false, Target::ReplaceExpand);

        let right_w = 3.0 * 30.0 + 100.0 + 3.0 * 30.0 + 12.0;
        let input_w = (r.w - 40.0 - right_w).clamp(120.0, 380.0);
        let input = Rect::new(38.0, y, input_w, row_h);
        let focused = self.focus == Focus::Find && self.focused;
        let caret = self.caret_on;
        self.find.query.paint(&self.gfx, &t, input, focused, caret);
        self.hits.push((input, Target::FindInput));

        let mut x = input.right() + 4.0;
        let opts = self.find.opts.clone();
        for (k, (label, on)) in [("Aa", opts.case_sensitive), ("W", opts.whole_word), (".*", opts.regex)].into_iter().enumerate() {
            self.button(Rect::new(x, y, 28.0, row_h), label, Font::UiStrong, on, Target::FindToggle(k as u8));
            x += 30.0;
        }
        // Match count.
        let ed = &self.docs[self.active].editor;
        let (count_text, error) = if let Some(e) = &ed.search.error {
            (e.clone(), true)
        } else if self.find.query.is_empty() {
            (String::new(), false)
        } else if ed.search.matches.is_empty() {
            ("No results".to_string(), true)
        } else {
            let n = ed.search.matches.len();
            let total = if ed.search.capped { format!("{n}+") } else { n.to_string() };
            match ed.current_match() {
                Some(i) => (format!("{} of {total}", i + 1), false),
                None => (format!("{total} found"), false),
            }
        };
        let count_r = Rect::new(x + 6.0, y, 100.0, row_h);
        self.gfx.text(&count_text, Font::UiSmall, count_r, if error { t.danger } else { t.text_muted }, Align::Left);
        x += 106.0;
        self.button(Rect::new(x, y, 28.0, row_h), icons::ARROW_UP, Font::IconSmall, false, Target::FindPrev);
        x += 30.0;
        self.button(Rect::new(x, y, 28.0, row_h), icons::ARROW_DOWN, Font::IconSmall, false, Target::FindNext);
        self.button(Rect::new(r.right() - 36.0, y, 28.0, row_h), icons::CLOSE, Font::IconSmall, false, Target::FindClose);

        if self.find.replace {
            let y2 = y + row_h + 4.0;
            let rin = Rect::new(38.0, y2, input_w, row_h);
            let focused = self.focus == super::Focus::Replace && self.focused;
            self.find.replacement.paint(&self.gfx, &t, rin, focused, caret);
            self.hits.push((rin, Target::ReplaceInput));
            let mut bx = rin.right() + 4.0;
            for (label, target) in [("Replace", Target::ReplaceOne), ("Replace All", Target::ReplaceAll)] {
                let w = self.gfx.measure(label, Font::Ui) + 20.0;
                let br = Rect::new(bx, y2, w, row_h);
                self.gfx.outline(br, t.border_strong);
                self.button(br, label, Font::Ui, false, target);
                bx += w + 4.0;
            }
        }
    }

    fn panel(&mut self, r: Rect) {
        let t = &self.theme;
        self.gfx.fill(Rect::new(r.x + 2.0, r.y + 3.0, r.w, r.h), t.shadow);
        self.gfx.fill(Rect::new(r.x - 1.0, r.y - 1.0, r.w + 2.0, r.h + 2.0), t.shadow.alpha(0.12));
        self.gfx.fill(r, t.overlay_bg);
        self.gfx.outline(r, t.border_strong);
    }

    pub(super) fn paint_overlays(&mut self) {
        if self.menu.is_some() {
            self.paint_menu();
        }
        if self.palette.is_some() {
            self.paint_palette();
        }
        if self.goto.is_some() {
            self.paint_goto();
        }
        if self.prompt.is_some() {
            self.paint_prompt();
        }
    }

    fn paint_menu(&mut self) {
        let t = self.theme.clone();
        let (w, h) = self.size;
        let menu = self.menu.as_ref().unwrap();
        let items = menu.items.clone();
        let hover = menu.hover;
        let (ax, ay) = menu.anchor;
        let upward = menu.upward;
        let label_w = items.iter().map(|e| self.gfx.measure(&e.label, Font::Ui)).fold(0.0, f32::max);
        let hint_w = items.iter().map(|e| self.gfx.measure(&e.hint, Font::UiSmall)).fold(0.0, f32::max);
        let width = (28.0 + label_w + 32.0 + hint_w + 16.0).max(180.0);
        let n_items = items.iter().filter(|e| e.cmd.is_some()).count() as f32;
        let n_seps = items.len() as f32 - n_items;
        let avail = if upward { ay - TITLE_H - 8.0 } else { h - ay - 8.0 };
        let item_h = ((avail - 8.0 - n_seps * MENU_SEP_H) / n_items).clamp(20.0, MENU_ITEM_H);
        let height = n_items * item_h + n_seps * MENU_SEP_H + 8.0;
        let x = ax.min(w - width - 4.0).max(4.0);
        let y = if upward { (ay - height - 2.0).max(TITLE_H) } else { ay };
        let panel = Rect::new(x, y, width, height);
        self.panel(panel);
        self.hits.push((panel, Target::MenuPanel));
        let mut iy = y + 4.0;
        for (i, e) in items.iter().enumerate() {
            if e.cmd.is_none() {
                self.gfx.fill(Rect::new(x + 8.0, iy + MENU_SEP_H / 2.0, width - 16.0, 1.0), t.border);
                iy += MENU_SEP_H;
                continue;
            }
            let r = Rect::new(x + 4.0, iy, width - 8.0, item_h);
            if hover == Some(i) {
                self.gfx.fill(r, t.active);
            }
            if e.checked {
                self.gfx.text(icons::CHECK, Font::IconSmall, Rect::new(r.x, r.y, 24.0, r.h), t.accent, Align::Center);
            }
            self.gfx.text(&e.label, Font::Ui, Rect::new(r.x + 24.0, r.y, label_w + 8.0, r.h), t.text, Align::Left);
            self.gfx.text(&e.hint, Font::UiSmall, Rect::new(r.right() - hint_w - 10.0, r.y, hint_w + 4.0, r.h), t.text_dim, Align::Right);
            self.hits.push((r, Target::MenuItem(i)));
            iy += item_h;
        }
    }

    fn paint_palette(&mut self) {
        let t = self.theme.clone();
        let (w, _) = self.size;
        let pw = (w - 40.0).min(580.0);
        let x = ((w - pw) / 2.0).round();
        let y = TITLE_H + 10.0;
        let rows = 12usize;
        let row_h = 28.0;
        let p = self.palette.as_mut().unwrap();
        let n = p.items.len();
        if p.selected < p.scroll {
            p.scroll = p.selected;
        } else if p.selected >= p.scroll + rows {
            p.scroll = p.selected + 1 - rows;
        }
        let shown = n.min(rows).max(1);
        let height = 48.0 + shown as f32 * row_h + 6.0;
        let panel = Rect::new(x, y, pw, height);
        self.panel(panel);
        self.hits.push((panel, Target::PalettePanel));
        let input = Rect::new(x + 8.0, y + 8.0, pw - 16.0, 32.0);
        let caret = self.caret_on;
        let focused = self.focused;
        let p = self.palette.as_mut().unwrap();
        p.input.paint(&self.gfx, &t, input, focused, caret);
        self.hits.push((input, Target::PaletteInput));
        let p = self.palette.as_ref().unwrap();
        let (scroll, selected, items) = (p.scroll, p.selected, p.items.clone());
        if items.is_empty() {
            self.gfx.text("No matching commands", Font::Ui, Rect::new(x + 16.0, y + 48.0, pw - 32.0, row_h), t.text_dim, Align::Left);
            return;
        }
        for (k, idx) in items.iter().enumerate().skip(scroll).take(rows) {
            let ry = y + 48.0 + (k - scroll) as f32 * row_h;
            let r = Rect::new(x + 4.0, ry, pw - 8.0, row_h);
            if k == selected {
                self.gfx.fill(r, t.active);
            }
            let info = &commands::COMMANDS[*idx];
            self.gfx.text(info.label, Font::Ui, Rect::new(r.x + 12.0, r.y, r.w - 140.0, r.h), t.text, Align::Left);
            let hint = commands::key_hint(info.cmd);
            self.gfx.text(&hint, Font::UiSmall, Rect::new(r.right() - 140.0, r.y, 128.0, r.h), t.text_dim, Align::Right);
            self.hits.push((r, Target::PaletteItem(*idx)));
        }
    }

    fn paint_goto(&mut self) {
        let t = self.theme.clone();
        let (w, _) = self.size;
        let pw = (w - 40.0).min(420.0);
        let x = ((w - pw) / 2.0).round();
        let y = TITLE_H + 10.0;
        let panel = Rect::new(x, y, pw, 74.0);
        self.panel(panel);
        self.hits.push((panel, Target::PalettePanel));
        let input = Rect::new(x + 8.0, y + 8.0, pw - 16.0, 32.0);
        let (caret, focused) = (self.caret_on, self.focused);
        if let Some(g) = &mut self.goto {
            g.paint(&self.gfx, &t, input, focused, caret);
        }
        self.hits.push((input, Target::GotoInput));
        let ed = &self.docs[self.active].editor;
        let (line, col) = ed.caret_line_col();
        let hint = format!("Current line {} of {}, column {}", line + 1, ed.buffer.len_lines(), col + 1);
        self.gfx.text(&hint, Font::UiSmall, Rect::new(x + 12.0, y + 44.0, pw - 24.0, 24.0), t.text_dim, Align::Left);
    }

    fn paint_prompt(&mut self) {
        let t = self.theme.clone();
        let (w, h) = self.size;
        self.gfx.fill(Rect::new(0.0, 0.0, w, h), t.backdrop);
        self.hits.push((Rect::new(0.0, 0.0, w, h), Target::Modal));
        let prompt = self.prompt.as_ref().unwrap();
        let (title, message, buttons, default) = (prompt.title.clone(), prompt.message.clone(), prompt.buttons.clone(), prompt.default);
        let pw = (w - 40.0).min(460.0);
        let ph = 150.0;
        let x = ((w - pw) / 2.0).round();
        let y = ((h - ph) / 2.5).round();
        let panel = Rect::new(x, y, pw, ph);
        self.panel(panel);
        self.gfx.text(&title, Font::UiStrong, Rect::new(x + 20.0, y + 16.0, pw - 40.0, 24.0), t.text, Align::Left);
        let layout = self.gfx.layout(&crate::gfx::utf16(&message), Font::Ui, pw - 40.0, true);
        self.gfx.draw_layout(&layout, x + 20.0, y + 48.0, t.text_muted);
        let mut bx = x + pw - 20.0;
        let by = y + ph - 46.0;
        for (i, label) in buttons.iter().enumerate().rev() {
            let bw = self.gfx.measure(label, Font::Ui) + 32.0;
            bx -= bw;
            let r = Rect::new(bx, by, bw, 30.0);
            let hovered = self.mouse.map(|(mx, my)| r.contains(mx, my)).unwrap_or(false);
            if i == default {
                self.gfx.fill(r, if hovered { t.accent.alpha(0.85) } else { t.accent });
                self.gfx.text(label, Font::Ui, r, t.accent_text, Align::Center);
            } else {
                self.gfx.fill(r, if hovered { t.hover } else { t.overlay_bg });
                self.gfx.outline(r, t.border_strong);
                self.gfx.text(label, Font::Ui, r, t.text, Align::Center);
            }
            self.hits.push((r, Target::PromptButton(i)));
            bx -= 8.0;
        }
    }
}
