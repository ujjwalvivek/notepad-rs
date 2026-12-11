//! Title bar (menus + tabs + caption buttons) and status bar.

use super::{overlays::MENU_BAR, App, MenuKind, StatusItem, Target, TITLE_H};
use crate::gfx::{icons, rgb, Align, Font, Rect};
use crate::platform::window::{Hit, Host};

const CAPTION_W: f32 = 46.0;
const TAB_MIN: f32 = 96.0;
const TAB_MAX: f32 = 220.0;

impl App {
    fn hovered(&self, r: Rect) -> bool {
        self.mouse.map(|(x, y)| r.contains(x, y)).unwrap_or(false)
    }

    pub(super) fn paint_title(&mut self, host: &Host) {
        let w = self.size.0;
        let t = self.theme.clone();
        let bg = if host.active { t.title_bg } else { t.title_bg_inactive };
        let text = if host.active { t.text } else { t.text_muted };
        self.gfx.fill(Rect::new(0.0, 0.0, w, TITLE_H), bg);

        // Brand icon.
        self.gfx.draw_icon(Rect::new(11.0, (TITLE_H - 16.0) / 2.0, 16.0, 16.0));

        // Menu bar.
        let mut x = 34.0;
        let open_bar = match self.menu.as_ref().map(|m| m.kind) {
            Some(MenuKind::Bar(b)) => Some(b),
            _ => None,
        };
        for (i, (name, _)) in MENU_BAR.iter().enumerate() {
            let tw = self.gfx.measure(name, Font::Ui) + 16.0;
            let r = Rect::new(x, 5.0, tw, TITLE_H - 10.0);
            if open_bar == Some(i) {
                self.gfx.fill(r, t.active);
            } else if self.hovered(r) {
                self.gfx.fill(r, t.hover);
            }
            let c = if open_bar == Some(i) { t.text } else { t.text_muted };
            self.gfx.text(name, Font::Ui, r, c, Align::Center);
            self.hits.push((r, Target::MenuBar(i)));
            x += tw;
        }
        x += 6.0;
        self.gfx.fill(Rect::new(x, 10.0, 1.0, TITLE_H - 20.0), t.border);
        x += 7.0;

        // Tabs.
        let caps_x = w - CAPTION_W * 3.0;
        let tabs_x0 = x;
        let tabs_end = (caps_x - 32.0 - 56.0).max(tabs_x0 + TAB_MIN);
        let available = tabs_end - tabs_x0;
        let mut widths: Vec<f32> = self
            .docs
            .iter()
            .map(|d| (self.gfx.measure(&d.title(), Font::Ui) + 48.0).clamp(TAB_MIN, TAB_MAX))
            .collect();
        let total: f32 = widths.iter().sum();
        if total > available {
            let scale = available / total;
            for wdt in &mut widths {
                *wdt = (*wdt * scale).max(TAB_MIN);
            }
        }
        let total: f32 = widths.iter().sum();
        // Keep the active tab in view.
        let max_scroll = (total - available).max(0.0);
        let active_left: f32 = widths[..self.active].iter().sum();
        let active_right = active_left + widths[self.active];
        if active_left < self.tab_scroll {
            self.tab_scroll = active_left;
        } else if active_right > self.tab_scroll + available {
            self.tab_scroll = active_right - available;
        }
        self.tab_scroll = self.tab_scroll.clamp(0.0, max_scroll);

        let strip = Rect::new(tabs_x0, 0.0, available, TITLE_H);
        self.gfx.push_clip(strip);
        let mut tx = tabs_x0 - self.tab_scroll;
        let mut active_rect = None;
        for i in 0..self.docs.len() {
            let tw = widths[i];
            let r = Rect::new(tx, 0.0, tw, TITLE_H);
            tx += tw;
            if r.right() < tabs_x0 || r.x > tabs_end {
                continue;
            }
            let is_active = i == self.active;
            let hovered = self.hovered(r) && self.menu.is_none();
            if is_active {
                self.gfx.fill(r, t.tab_active_bg);
                active_rect = Some(r);
            } else if hovered {
                self.gfx.fill(r, t.hover);
            }
            // Separators between tabs.
            self.gfx.fill(Rect::new(r.right() - 1.0, if is_active { 0.0 } else { 8.0 }, 1.0, if is_active { TITLE_H } else { TITLE_H - 16.0 }), t.border);
            if is_active && i > 0 {
                self.gfx.fill(Rect::new(r.x - 1.0, 0.0, 1.0, TITLE_H), t.border);
            }
            let doc = &self.docs[i];
            let label_color = if is_active { text } else { t.text_muted };
            self.gfx.text(&doc.title(), Font::Ui, Rect::new(r.x + 12.0, 0.0, tw - 44.0, TITLE_H), label_color, Align::Left);
            let close = Rect::new(r.right() - 30.0, (TITLE_H - 20.0) / 2.0, 20.0, 20.0);
            let close_hover = self.hovered(close);
            if doc.is_dirty() && !hovered {
                let dot = Rect::new(close.x + 6.0, close.y + 6.0, 8.0, 8.0);
                self.gfx.fill_round(dot, 4.0, if is_active { t.text } else { t.text_muted });
            } else if is_active || hovered {
                if close_hover {
                    self.gfx.fill(close, t.active);
                }
                self.gfx.text(icons::CLOSE, Font::IconSmall, close, if close_hover { t.text } else { t.text_muted }, Align::Center);
            }
            // Shown in the other split pane: accent underline.
            if self.split.as_ref().map(|s| s.other == doc.id).unwrap_or(false) {
                self.gfx.fill(Rect::new(r.x + 8.0, TITLE_H - 3.0, tw - 16.0, 2.0), t.accent.alpha(0.8));
            }
            if self.tab_drag.map(|(k, _, moved)| moved && k == i).unwrap_or(false) {
                self.gfx.outline(r, t.accent.alpha(0.6));
            }
            self.hits.push((r, Target::Tab(i)));
            self.hits.push((close, Target::TabClose(i)));
        }
        self.gfx.pop_clip();

        // New tab button.
        let nx = (tabs_x0 - self.tab_scroll + total).min(tabs_end) + 4.0;
        let nr = Rect::new(nx, 5.0, 28.0, TITLE_H - 10.0);
        if self.hovered(nr) {
            self.gfx.fill(nr, t.hover);
        }
        self.gfx.text(icons::ADD, Font::Icon, nr, t.text_muted, Align::Center);
        self.hits.push((nr, Target::NewTab));

        // Empty space: window drag (and native double-click maximize).
        let drag = Rect::new(nr.right(), 0.0, (caps_x - nr.right()).max(0.0), TITLE_H);
        self.hits.push((drag, Target::Caption));

        // Caption buttons (hit-tested as non-client: snap layouts work).
        let maximized = host.is_maximized();
        let buttons = [
            (Hit::Min, Target::Min, icons::MINIMIZE),
            (Hit::Max, Target::Max, if maximized { icons::RESTORE } else { icons::MAXIMIZE }),
            (Hit::Close, Target::Close, icons::CLOSE),
        ];
        for (k, (hit, target, glyph)) in buttons.into_iter().enumerate() {
            let r = Rect::new(caps_x + k as f32 * CAPTION_W, 0.0, CAPTION_W, TITLE_H);
            let hovered = host.nc_hover == Some(hit);
            let pressed = host.nc_pressed == Some(hit);
            let mut glyph_color = text;
            if hit == Hit::Close && (hovered || pressed) {
                self.gfx.fill(r, if pressed { t.close_hover.alpha(0.85) } else { t.close_hover });
                glyph_color = rgb(0xFFFFFF);
            } else if pressed {
                self.gfx.fill(r, t.active);
            } else if hovered {
                self.gfx.fill(r, t.hover);
            }
            self.gfx.text(glyph, Font::Icon, r, glyph_color, Align::Center);
            self.hits.push((r, target));
        }

        // Bottom border, open under the active tab so it merges with the editor.
        let y = TITLE_H - 1.0;
        match active_rect {
            Some(a) => {
                self.gfx.fill(Rect::new(0.0, y, a.x.max(tabs_x0), 1.0), t.border);
                self.gfx.fill(Rect::new(a.right().min(tabs_end), y, w, 1.0), t.border);
            }
            _ => self.gfx.fill(Rect::new(0.0, y, w, 1.0), t.border),
        }
    }

    pub(super) fn paint_status(&mut self, r: Rect) {
        let t = self.theme.clone();
        self.gfx.fill(r, t.panel_bg);
        self.gfx.fill(Rect::new(r.x, r.y, r.w, 1.0), t.border);
        let doc = &self.docs[self.active];
        let ed = &doc.editor;
        let (line, col) = ed.caret_line_col();
        let mut pos = format!("Ln {}, Col {}", line + 1, col + 1);
        if ed.sels.len() > 1 {
            pos.push_str(&format!("  ·  {} cursors", ed.sels.len()));
        } else if ed.selected_chars() > 0 {
            pos.push_str(&format!("  ({} selected)", ed.selected_chars()));
        }
        let lang = ed.lang.name.to_string();
        let indent = if ed.hard_tabs { format!("Tab Size: {}", ed.tab_size) } else { format!("Spaces: {}", ed.tab_size) };
        let enc = doc.encoding.label().to_string();
        let eol = doc.eol.label().to_string();
        let zoom = (self.settings.font_size / super::session::Settings::default().font_size * 100.0).round() as i32;

        let mut x = r.x + 4.0;
        let item = |app: &mut App, x: f32, label: &str, target: StatusItem, align_right: bool| -> f32 {
            let w = app.gfx.measure(label, Font::UiSmall) + 16.0;
            let rx = if align_right { x - w } else { x };
            let rr = Rect::new(rx, r.y + 1.0, w, r.h - 1.0);
            if app.hovered(rr) && app.prompt.is_none() {
                app.gfx.fill(rr, t.hover);
            }
            app.gfx.text(label, Font::UiSmall, rr, t.text_muted, Align::Center);
            app.hits.push((rr, super::Target::Status(target)));
            w
        };
        x += item(self, x, &pos, StatusItem::Position, false);

        let mut rx = r.right() - 6.0;
        let mut right = vec![(lang, StatusItem::Language), (eol, StatusItem::Eol), (enc, StatusItem::Encoding), (indent, StatusItem::Indent)];
        if zoom != 100 {
            right.push((format!("{zoom}%"), StatusItem::Zoom));
        }
        for (label, target) in right {
            rx -= item(self, rx, &label, target, true);
        }
        if let Some(msg) = self.status.clone() {
            let w = (rx - x - 16.0).max(0.0);
            self.gfx.text(&msg, Font::UiSmall, Rect::new(x + 8.0, r.y, w, r.h), t.text, Align::Left);
        }
    }
}
