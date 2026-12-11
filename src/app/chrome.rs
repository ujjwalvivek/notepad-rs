//! The canvas chrome: almost none.
//!
//! - Header band (same color as the text): a quiet breadcrumb per pane, a
//!   file-count pill that summons the rail, the Ctrl K pill, and squared
//!   hand-drawn traffic lights. Empty space drags the window.
//! - Footer band: a dim corner note (line:col · language) that expands to
//!   indent / encoding / EOL on hover, plus transient toasts.
//! - Rail: open files as a vertical list. Hidden by default (no strip);
//!   slides in from the left edge, pins with Ctrl+B.
//! - Alt: a classic menu strip appears for discoverability.

use super::overlays::MENU_BAR;
use super::{App, MenuKind, StatusItem, Target, FOOTER_H, HEADER_H, RAIL_W};
use crate::gfx::{rgb, Align, Color, Font, Icon, Rect};
use crate::platform::window::{Hit, Host};

const LIGHT: f32 = 12.0;
const LIGHT_HIT_W: f32 = 30.0;
const RAIL_ROW_H: f32 = 30.0;

/// Squared traffic lights, muted to sit with the ink look.
const LIGHT_MIN: Color = rgb(0xD9A43A);
const LIGHT_MAX: Color = rgb(0x5DAE62);
const LIGHT_CLOSE: Color = rgb(0xE0564F);

fn parent_name(p: &std::path::Path) -> String {
    p.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

impl App {
    pub(super) fn hovered(&self, r: Rect) -> bool {
        self.mouse.map(|(x, y)| r.contains(x, y)).unwrap_or(false)
    }

    pub(super) fn paint_header(&mut self, host: &Host) {
        let t = self.theme.clone();
        let w = self.size.0;
        // Whole band drags the window; interactive bits are pushed on top.
        self.hits.push((Rect::new(0.0, 0.0, w, HEADER_H), Target::Caption));

        // Breadcrumbs: focused pane bright, other pane dim.
        let (focused_r, other) = self.pane_rects();
        let other_doc = self.split.as_ref().and_then(|s| self.docs.iter().position(|d| d.id == s.other));
        let mut crumbs = vec![(focused_r, self.active, true)];
        if let (Some((orect, _)), Some(oi)) = (other, other_doc) {
            crumbs.push((orect, oi, false));
        }
        let lights_x = w - 3.0 * LIGHT_HIT_W - 6.0;
        let pill_w = 78.0;
        let pill_x = lights_x - pill_w - 10.0;
        for (k, (pane, di, focused)) in crumbs.into_iter().enumerate() {
            let doc = &self.docs[di];
            let name = doc.title();
            let dir = doc.path.as_ref().map(|p| parent_name(p)).filter(|d| !d.is_empty());
            let max_right = if pane.right() > pill_x - 8.0 { pill_x - 8.0 } else { pane.right() - 8.0 };
            let mut x = pane.x + 16.0;
            let start = x;
            let ink = host.active && focused;
            if let Some(dir) = &dir {
                let dw = self.gfx.measure(dir, Font::Ui).min(160.0);
                self.gfx.text(dir, Font::Ui, Rect::new(x, 0.0, dw, HEADER_H), t.text_dim, Align::Left);
                x += dw + 6.0;
                self.gfx.text("/", Font::Ui, Rect::new(x, 0.0, 10.0, HEADER_H), t.text_dim, Align::Left);
                x += 12.0;
            }
            let nw = self.gfx.measure(&name, Font::UiStrong).min((max_right - x - 40.0).max(20.0));
            self.gfx.text(&name, Font::UiStrong, Rect::new(x, 0.0, nw, HEADER_H), if ink { t.text } else { t.text_muted }, Align::Left);
            x += nw + 8.0;
            if doc.is_dirty() {
                self.gfx.fill_round(Rect::new(x, HEADER_H / 2.0 - 3.0, 6.0, 6.0), 3.0, if ink { t.text } else { t.text_muted });
                x += 14.0;
            }
            // File count: the only hint that the hidden rail has more.
            if k == 0 && self.docs.len() > 1 && !self.rail_pinned {
                let label = self.docs.len().to_string();
                let cw = self.gfx.measure(&label, Font::UiSmall) + 12.0;
                let r = Rect::new(x, HEADER_H / 2.0 - 9.0, cw, 18.0);
                let hot = self.hovered(r) || self.rail_open;
                self.gfx.sketch_rect(r, if hot { t.text_muted } else { t.text_dim }, 1.0, 7);
                self.gfx.text(&label, Font::UiSmall, r, if hot { t.text } else { t.text_muted }, Align::Center);
                x += cw;
            }
            self.hits.push((Rect::new(start - 6.0, 4.0, x - start + 12.0, HEADER_H - 8.0), Target::Crumb));
            // Split: each pane can be closed from its breadcrumb.
            if self.split.is_some() {
                let b = Rect::new(x + 8.0, HEADER_H / 2.0 - 10.0, 20.0, 20.0);
                let hot = self.hovered(b);
                if hot {
                    self.gfx.fill(b, t.hover);
                }
                self.gfx.icon(Icon::Close, b.inset(5.5, 5.5), if hot { t.text } else { t.text_dim }, 1.0);
                self.hits.push((b, Target::PaneClose(!focused)));
            }
        }

        // Ctrl K pill.
        let pill = Rect::new(pill_x, HEADER_H / 2.0 - 11.0, pill_w, 22.0);
        let hot = self.hovered(pill);
        if hot {
            self.gfx.fill(pill, t.hover);
        }
        self.gfx.sketch_rect(pill, if hot { t.text_muted } else { t.border_strong }, 1.0, 3);
        self.gfx.icon(Icon::Search, Rect::new(pill.x + 8.0, pill.y + 4.0, 14.0, 14.0), if hot { t.text } else { t.text_muted }, 0.9);
        self.gfx.text("Ctrl K", Font::UiSmall, Rect::new(pill.x + 26.0, pill.y, pill.w - 32.0, pill.h), if hot { t.text } else { t.text_muted }, Align::Center);
        self.hits.push((pill, Target::CmdPill));

        self.paint_lights(host, lights_x);
    }

    /// Squared traffic lights; glyphs appear when any of them is hovered.
    fn paint_lights(&mut self, host: &Host, x0: f32) {
        let t = self.theme.clone();
        let reveal = host.nc_hover.is_some() || host.nc_pressed.is_some();
        let maximized = host.is_maximized();
        let lights = [
            (Hit::Min, Target::Min, LIGHT_MIN, Icon::Minimize),
            (Hit::Max, Target::Max, LIGHT_MAX, if maximized { Icon::Restore } else { Icon::Maximize }),
            (Hit::Close, Target::Close, LIGHT_CLOSE, Icon::Close),
        ];
        for (k, (hit, target, color, glyph)) in lights.into_iter().enumerate() {
            let hit_r = Rect::new(x0 + k as f32 * LIGHT_HIT_W, 0.0, LIGHT_HIT_W, HEADER_H);
            let sq = Rect::new(hit_r.x + (LIGHT_HIT_W - LIGHT) / 2.0, (HEADER_H - LIGHT) / 2.0, LIGHT, LIGHT);
            let pressed = host.nc_pressed == Some(hit);
            if host.active || reveal {
                self.gfx.sketch_fill(sq, if pressed { color.alpha(0.7) } else { color }, 11 + k as u32);
            } else {
                self.gfx.sketch_rect(sq, t.text_dim, 1.1, 11 + k as u32);
            }
            if reveal {
                self.gfx.icon(glyph, sq.inset(1.5, 1.5), rgb(0x1A1A1A).alpha(0.85), 1.1);
            }
            self.hits.push((hit_r, target));
        }
    }

    pub(super) fn paint_footer(&mut self) {
        let t = self.theme.clone();
        let content = self.content_rect();
        let band = Rect::new(content.x, self.size.1 - FOOTER_H, content.w, FOOTER_H);
        let expanded = self.hovered(band) && self.prompt.is_none();
        let doc = &self.docs[self.active];
        if doc.welcome {
            if let Some(msg) = self.status.clone() {
                self.gfx.text(&msg, Font::UiSmall, Rect::new(band.x + 16.0, band.y, band.w - 32.0, band.h), t.text_muted, Align::Left);
            }
            return;
        }
        let ed = &doc.editor;
        let (line, col) = ed.caret_line_col();
        let mut pos = format!("{}:{}", line + 1, col + 1);
        if ed.sels.len() > 1 {
            pos.push_str(&format!(" · {} cursors", ed.sels.len()));
        } else if ed.selected_chars() > 0 {
            pos.push_str(&format!(" · {} selected", ed.selected_chars()));
        }
        let mut items: Vec<(String, StatusItem)> = vec![(pos, StatusItem::Position)];
        let zoom = (self.settings.font_size / super::session::Settings::default().font_size * 100.0).round() as i32;
        if expanded {
            let indent = if ed.hard_tabs { format!("tabs {}", ed.tab_size) } else { format!("spaces {}", ed.tab_size) };
            items.push((indent, StatusItem::Indent));
            items.push((doc.encoding.label().to_string(), StatusItem::Encoding));
            items.push((doc.eol.label().to_string(), StatusItem::Eol));
        } else if doc.encoding != crate::text::encoding::Encoding::Utf8 {
            // Only unusual encodings are worth a glance.
            items.push((doc.encoding.label().to_string(), StatusItem::Encoding));
        }
        if zoom != 100 {
            items.push((format!("{zoom}%"), StatusItem::Zoom));
        }
        items.push((ed.lang.name.to_lowercase(), StatusItem::Language));

        let mut x = band.right() - 14.0;
        for (label, target) in items.into_iter().rev() {
            let w = self.gfx.measure(&label, Font::UiSmall) + 14.0;
            x -= w;
            let r = Rect::new(x, band.y + 2.0, w, band.h - 4.0);
            let hot = self.hovered(r);
            if hot {
                self.gfx.fill(r, t.hover);
            }
            self.gfx.text(&label, Font::UiSmall, r, if hot || expanded { t.text_muted } else { t.text_dim }, Align::Center);
            self.hits.push((r, Target::Status(target)));
            x -= 2.0;
        }
        if let Some(msg) = self.status.clone() {
            let w = (x - band.x - 24.0).max(0.0);
            self.gfx.text(&msg, Font::UiSmall, Rect::new(band.x + 16.0, band.y, w, band.h), t.text_muted, Align::Left);
        }
    }

    /// The Alt menu strip (File Edit Selection View), shown on Alt / F10.
    pub(super) fn paint_alt_menu(&mut self) {
        let bar_open = matches!(self.menu.as_ref().map(|m| m.kind), Some(MenuKind::Bar(_)));
        if !self.alt_menu && !bar_open {
            return;
        }
        let t = self.theme.clone();
        let open = match self.menu.as_ref().map(|m| m.kind) {
            Some(MenuKind::Bar(b)) => Some(b),
            _ => None,
        };
        let x0 = self.content_rect().x + 10.0;
        let widths: Vec<f32> = MENU_BAR.iter().map(|(n, _)| self.gfx.measure(n, Font::Ui) + 18.0).collect();
        let strip = Rect::new(x0, 5.0, widths.iter().sum::<f32>() + 8.0, HEADER_H - 10.0);
        self.panel(strip);
        let mut x = strip.x + 4.0;
        for (i, (name, _)) in MENU_BAR.iter().enumerate() {
            let r = Rect::new(x, strip.y + 2.0, widths[i], strip.h - 4.0);
            if open == Some(i) {
                self.gfx.fill(r, t.active);
            } else if self.hovered(r) {
                self.gfx.fill(r, t.hover);
            }
            self.gfx.text(name, Font::Ui, r, t.text, Align::Center);
            self.hits.push((r, Target::MenuBar(i)));
            x += widths[i];
        }
    }

    /// While a file is dragged out of the rail: a ghost card under the
    /// pointer and the pane it would land in.
    pub(super) fn paint_drag_feedback(&mut self) {
        let Some((index, _, true)) = self.tab_drag else { return };
        let Some((mx, my)) = self.mouse else { return };
        let Some(doc) = self.docs.get(index) else { return };
        let t = self.theme.clone();
        let name = doc.title();
        let dirty = doc.is_dirty();
        let fade = self.motion.drop.value();
        if let Some(target) = self.drop_target() {
            self.gfx.push_fade(fade, 0.0, 0.0);
            let zone = match (target, self.pane_rects()) {
                (super::DropTarget::NewSplit, (r, _)) => Rect::new(r.x + r.w / 2.0, r.y, r.w / 2.0, r.h),
                (super::DropTarget::Focused, (r, _)) => r,
                (super::DropTarget::Other, (_, Some((r, _)))) => r,
                (super::DropTarget::Other, (r, None)) => r,
            };
            let zone = zone.inset(8.0, 8.0);
            self.gfx.fill(zone, t.accent.alpha(0.07));
            self.gfx.sketch_rect(zone, t.accent.alpha(0.7), 1.4, 21);
            let label = if target == super::DropTarget::NewSplit { "Open in split" } else { "Show here" };
            let lw = self.gfx.measure(label, Font::Ui) + 24.0;
            let lr = Rect::new(zone.x + (zone.w - lw) / 2.0, zone.y + zone.h / 2.0 - 14.0, lw, 28.0);
            self.gfx.fill(lr, t.overlay_bg);
            self.gfx.sketch_rect(lr, t.accent.alpha(0.6), 1.0, 22);
            self.gfx.text(label, Font::Ui, lr, t.text, Align::Center);
            self.gfx.pop_fade();
        }
        // Ghost card.
        let w = self.gfx.measure(&name, Font::Ui).min(220.0) + if dirty { 40.0 } else { 26.0 };
        let card = Rect::new(mx + 14.0, my - 14.0, w, 28.0);
        self.gfx.fill(Rect::new(card.x + 2.0, card.y + 3.0, card.w, card.h), t.shadow.alpha(0.25));
        self.gfx.fill(card, t.overlay_bg);
        self.gfx.sketch_rect(card, t.border_strong, 1.0, 23);
        let mut tx = card.x + 13.0;
        if dirty {
            self.gfx.fill_round(Rect::new(tx, card.y + 11.0, 6.0, 6.0), 3.0, t.text);
            tx += 14.0;
        }
        self.gfx.text(&name, Font::Ui, Rect::new(tx, card.y, card.right() - tx - 10.0, card.h), t.text, Align::Left);
    }

    /// Rail: open files, new/open, recently closed.
    pub(super) fn paint_rail(&mut self) {
        let p = self.motion.rail.value();
        if p <= 0.001 {
            return;
        }
        let slide = -RAIL_W * (1.0 - p);
        self.gfx.push_fade(1.0, slide, 0.0);
        self.paint_rail_body();
        self.gfx.pop_fade();
    }

    fn paint_rail_body(&mut self) {
        let t = self.theme.clone();
        let h = self.size.1;
        let panel = Rect::new(0.0, 0.0, RAIL_W, h);
        if !self.rail_pinned {
            // Floating: soft shadow over the text.
            self.gfx.fill(Rect::new(RAIL_W, 0.0, 10.0, h), t.shadow.alpha(0.10));
            self.gfx.fill(Rect::new(RAIL_W, 0.0, 4.0, h), t.shadow.alpha(0.16));
        }
        self.gfx.fill(panel, t.rail_bg);
        self.gfx.fill(Rect::new(RAIL_W - 1.0, 0.0, 1.0, h), t.border);
        self.hits.push((panel, Target::RailPanel));

        // Header row: label + pin.
        self.gfx.icon(Icon::Files, Rect::new(16.0, (HEADER_H - 14.0) / 2.0, 14.0, 14.0), t.text_muted, 1.0);
        self.gfx.text("Open files", Font::UiSmall, Rect::new(38.0, 0.0, 120.0, HEADER_H), t.text_muted, Align::Left);
        let pin = Rect::new(RAIL_W - 38.0, (HEADER_H - 26.0) / 2.0, 26.0, 26.0);
        if self.hovered(pin) {
            self.gfx.fill(pin, t.hover);
        }
        let pin_color = if self.rail_pinned { t.accent } else if self.hovered(pin) { t.text } else { t.text_dim };
        self.gfx.icon(Icon::Pin, pin.inset(5.0, 5.0), pin_color, 1.0);
        self.hits.push((pin, Target::RailPin));

        // Rows: a split of two different files is one joined row
        // (like split tabs in Zen/Arc), ordered as the panes are.
        enum Row {
            One(usize),
            Pair(usize, usize),
        }
        let other_idx = self.split.as_ref().and_then(|s| self.docs.iter().position(|d| d.id == s.other));
        let pair = other_idx.filter(|oi| *oi != self.active).map(|oi| {
            let right = self.split.as_ref().map(|s| s.focus_right).unwrap_or(true);
            if right { (oi, self.active) } else { (self.active, oi) }
        });
        let mut rows = Vec::new();
        for i in 0..self.docs.len() {
            match pair {
                Some((l, r)) if i == l.min(r) => rows.push(Row::Pair(l, r)),
                Some((l, r)) if i == l.max(r) => {}
                _ => rows.push(Row::One(i)),
            }
        }
        let same_doc_split = other_idx == Some(self.active);
        let list_top = HEADER_H + 2.0;
        let footer_rows = 2.0 + self.closed.len().min(5) as f32 + 1.5;
        let list_h = (h - list_top - footer_rows * RAIL_ROW_H).max(RAIL_ROW_H * 3.0);
        let max_scroll = (rows.len() as f32 * RAIL_ROW_H - list_h).max(0.0);
        self.rail_scroll = self.rail_scroll.clamp(0.0, max_scroll);
        self.gfx.push_clip(Rect::new(0.0, list_top, RAIL_W, list_h));
        for (k, row) in rows.iter().enumerate() {
            let y = list_top + k as f32 * RAIL_ROW_H - self.rail_scroll;
            if y + RAIL_ROW_H < list_top || y > list_top + list_h {
                continue;
            }
            let r = Rect::new(6.0, y, RAIL_W - 12.0, RAIL_ROW_H);
            match *row {
                Row::Pair(l, rt) => {
                    self.gfx.fill(r, t.active);
                    let unsplit = Rect::new(r.right() - 26.0, r.y + 5.0, 20.0, 20.0);
                    let half_w = (unsplit.x - r.x - 4.0) / 2.0;
                    for (side, di) in [(0usize, l), (1, rt)] {
                        let hr = Rect::new(r.x + side as f32 * (half_w + 1.0), r.y, half_w, r.h);
                        let doc = &self.docs[di];
                        let focused = di == self.active;
                        if focused {
                            self.gfx.fill(Rect::new(hr.x, hr.y + 7.0, 2.0, hr.h - 14.0), t.accent);
                        } else if self.hovered(hr) {
                            self.gfx.fill(hr, t.hover);
                        }
                        let mut tx = hr.x + 10.0;
                        if doc.is_dirty() {
                            self.gfx.fill_round(Rect::new(tx, hr.y + hr.h / 2.0 - 3.0, 6.0, 6.0), 3.0, if focused { t.text } else { t.text_muted });
                            tx += 11.0;
                        }
                        self.gfx.text(&doc.title(), Font::Ui, Rect::new(tx, hr.y, hr.right() - tx - 4.0, hr.h), if focused { t.text } else { t.text_muted }, Align::Left);
                        self.hits.push((hr, Target::Tab(di)));
                    }
                    // Seam between the two halves.
                    self.gfx.fill(Rect::new(r.x + half_w, r.y + 7.0, 1.0, r.h - 14.0), t.border_strong);
                    let hot = self.hovered(unsplit);
                    if hot {
                        self.gfx.fill(unsplit, t.hover);
                    }
                    self.gfx.icon(Icon::Split, unsplit.inset(4.0, 4.0), if hot { t.text } else { t.accent.alpha(0.85) }, 1.0);
                    self.hits.push((unsplit, Target::Unsplit));
                }
                Row::One(i) => {
                    let doc = &self.docs[i];
                    let active = i == self.active;
                    let hot = self.hovered(r);
                    let dragging = self.tab_drag.map(|(k, _, moved)| moved && k == i).unwrap_or(false);
                    if active {
                        self.gfx.fill(r, t.active);
                        self.gfx.fill(Rect::new(r.x, r.y + 7.0, 2.0, r.h - 14.0), t.accent);
                    } else if hot || dragging {
                        self.gfx.fill(r, t.hover);
                    }
                    if doc.is_dirty() {
                        self.gfx.fill_round(Rect::new(r.x + 10.0, r.y + r.h / 2.0 - 3.0, 6.0, 6.0), 3.0, if active { t.text } else { t.text_muted });
                    }
                    let name = doc.title();
                    self.gfx.text(&name, Font::Ui, Rect::new(r.x + 24.0, r.y, r.w - 110.0, r.h), if active { t.text } else { t.text_muted }, Align::Left);
                    let close = Rect::new(r.right() - 26.0, r.y + 5.0, 20.0, 20.0);
                    if hot {
                        let ch = self.hovered(close);
                        if ch {
                            self.gfx.fill(close, t.active);
                        }
                        self.gfx.icon(Icon::Close, close.inset(5.0, 5.0), if ch { t.text } else { t.text_muted }, 1.0);
                    } else {
                        let dir = doc.path.as_ref().map(|p| parent_name(p)).unwrap_or_default();
                        self.gfx.text(&dir, Font::UiSmall, Rect::new(r.right() - 90.0, r.y, 82.0, r.h), t.text_dim, Align::Right);
                    }
                    if active && same_doc_split {
                        // Same file in both panes.
                        self.gfx.icon(Icon::Split, Rect::new(r.right() - 112.0, r.y + 9.0, 12.0, 12.0), t.accent.alpha(0.8), 1.0);
                    }
                    self.hits.push((r, Target::Tab(i)));
                    if hot {
                        self.hits.push((close, Target::TabClose(i)));
                    }
                }
            }
        }
        self.gfx.pop_clip();

        // New / Open.
        let mut y = list_top + list_h + 6.0;
        self.gfx.fill(Rect::new(16.0, y - 3.0, RAIL_W - 32.0, 1.0), t.border);
        for (icon, label, hint, target) in [(Icon::Plus, "New file", "Ctrl+N", Target::NewTab), (Icon::Folder, "Open…", "Ctrl+O", Target::RailOpen)] {
            let r = Rect::new(6.0, y, RAIL_W - 12.0, RAIL_ROW_H);
            let hot = self.hovered(r);
            if hot {
                self.gfx.fill(r, t.hover);
            }
            self.gfx.icon(icon, Rect::new(r.x + 8.0, r.y + 8.0, 14.0, 14.0), if hot { t.text } else { t.text_muted }, 1.0);
            self.gfx.text(label, Font::Ui, Rect::new(r.x + 30.0, r.y, 120.0, r.h), if hot { t.text } else { t.text_muted }, Align::Left);
            self.gfx.text(hint, Font::UiSmall, Rect::new(r.right() - 70.0, r.y, 62.0, r.h), t.text_dim, Align::Right);
            self.hits.push((r, target));
            y += RAIL_ROW_H;
        }
        // Recently closed.
        if !self.closed.is_empty() {
            y += 6.0;
            self.gfx.text("Recently closed", Font::UiSmall, Rect::new(16.0, y, 160.0, 20.0), t.text_dim, Align::Left);
            y += 22.0;
            let recent: Vec<(usize, std::path::PathBuf)> = self.closed.iter().cloned().enumerate().rev().take(5).collect();
            for (k, p) in recent {
                let r = Rect::new(6.0, y, RAIL_W - 12.0, 26.0);
                let hot = self.hovered(r);
                if hot {
                    self.gfx.fill(r, t.hover);
                }
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.gfx.text(&name, Font::UiSmall, Rect::new(r.x + 24.0, r.y, r.w - 100.0, r.h), if hot { t.text_muted } else { t.text_dim }, Align::Left);
                self.gfx.text(&parent_name(&p), Font::UiSmall, Rect::new(r.right() - 90.0, r.y, 82.0, r.h), t.text_dim, Align::Right);
                self.hits.push((r, Target::RailRecent(k)));
                y += 26.0;
            }
        }
    }
}
