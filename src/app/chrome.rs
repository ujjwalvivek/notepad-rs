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
use super::{App, Focus, MenuKind, StatusItem, Target, BRAND, FOOTER_H, HEADER_H, RAIL_W};
use crate::gfx::{rgb, Align, Color, Font, Icon, Rect};
use crate::platform::window::{Hit, Host};

const LIGHT: f32 = 12.0;
const LIGHT_HIT_W: f32 = 30.0;
const RAIL_ROW_H: f32 = 30.0;
const SECTION_H: f32 = 30.0;

/// Squared traffic lights, muted to sit with the ink look.
const LIGHT_MIN: Color = rgb(0xD9A43A);
const LIGHT_MAX: Color = rgb(0x5DAE62);
const LIGHT_CLOSE: Color = rgb(0xE0564F);

/// 12345 -> "12,345".
fn group(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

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
        let md = self.docs[self.active].editor.lang.id == "markdown" && !self.docs[self.active].read_only();
        let chips_left = if md { pill_x - 36.0 } else { pill_x };
        let alt_strip = self.alt_menu || matches!(self.menu.as_ref().map(|m| m.kind), Some(MenuKind::Bar(_)));
        for (k, (pane, di, focused)) in crumbs.into_iter().enumerate() {
            if k == 0 && alt_strip {
                continue; // the breadcrumb becomes the menu (paint_alt_menu)
            }
            let doc = &self.docs[di];
            let name = doc.title();
            let dir = doc.path.as_ref().map(|p| parent_name(p)).filter(|d| !d.is_empty());
            let max_right = if pane.right() > chips_left - 8.0 { chips_left - 8.0 } else { pane.right() - 8.0 };
            let ink = host.active && focused;
            // Measure first: the crumb sits in a hand-drawn box like the Ctrl K pill.
            let dw = dir.as_ref().map(|d| self.gfx.measure(d, Font::Ui).min(160.0)).unwrap_or(0.0);
            let count = (k == 0 && self.docs.len() > 1 && !self.rail_pinned).then(|| format!("· {}", self.docs.len()));
            let cw = count.as_ref().map(|c| self.gfx.measure(c, Font::UiSmall) + 8.0).unwrap_or(0.0);
            let dot_w = if doc.is_dirty() { 14.0 } else { 0.0 };
            let lead = if dir.is_some() { dw + 18.0 } else { 0.0 };
            let box_x = pane.x + 10.0;
            let max_name = (max_right - box_x - 20.0 - lead - dot_w - cw - 40.0).max(20.0);
            let nw = self.gfx.measure(&name, Font::UiStrong).min(max_name);
            let close_w = if self.split.is_some() { 22.0 } else { 0.0 };
            let box_w = 10.0 + lead + nw + 6.0 + dot_w + cw + 6.0 + close_w;
            let boxr = Rect::new(box_x, HEADER_H / 2.0 - 11.0, box_w, 22.0);
            let hot = self.hovered(boxr) || (k == 0 && self.rail_open);
            self.gfx.fill(boxr, if hot { t.hover } else { t.editor_bg });
            self.gfx.sketch_rect(boxr, if hot { t.text_muted } else { t.border_strong }, 1.0, 5 + k as u32);
            let mut x = box_x + 10.0;
            if let Some(dir) = &dir {
                self.gfx.text(dir, Font::Ui, Rect::new(x, 0.0, dw, HEADER_H), t.text_dim, Align::Left);
                x += dw + 6.0;
                self.gfx.text("/", Font::Ui, Rect::new(x, 0.0, 10.0, HEADER_H), t.text_dim, Align::Left);
                x += 12.0;
            }
            self.gfx.text(&name, Font::UiStrong, Rect::new(x, 0.0, nw, HEADER_H), if ink { t.text } else { t.text_muted }, Align::Left);
            x += nw + 6.0;
            if doc.is_dirty() {
                self.gfx.fill(Rect::new(x + 2.0, HEADER_H / 2.0 - 3.0, 6.0, 6.0), if ink { t.text } else { t.text_muted });
                x += dot_w;
            }
            // File count: the only hint that the hidden rail has more.
            if let Some(c) = &count {
                self.gfx.text(c, Font::UiSmall, Rect::new(x, 0.0, cw, HEADER_H), if hot { t.text_muted } else { t.text_dim }, Align::Left);
            }
            self.hits.push((boxr, Target::Crumb));
            // Split: each pane closes from inside its own chip.
            if self.split.is_some() {
                let b = Rect::new(boxr.right() - 22.0, boxr.y + 2.0, 18.0, 18.0);
                let bh = self.hovered(b);
                if bh {
                    self.gfx.fill(b, t.active);
                }
                self.gfx.icon(Icon::Close, b.inset(5.0, 5.0), if bh { t.text } else { t.text_dim }, 1.0);
                self.hits.push((b, Target::PaneClose(!focused)));
            }
        }

        // Markdown preview pane label.
        if self.preview_active() {
            if let Some((prect, _)) = self.pane_rects().1 {
                // Preview gets the same chip as a breadcrumb: eye, label, x.
                let lw = self.gfx.measure("Preview", Font::UiStrong);
                let chip = Rect::new(prect.x + 10.0, HEADER_H / 2.0 - 11.0, 10.0 + 16.0 + 6.0 + lw + 6.0 + 22.0, 22.0);
                self.gfx.fill(chip, t.editor_bg);
                self.gfx.sketch_rect(chip, t.border_strong, 1.0, 17);
                self.gfx.icon(Icon::Eye, Rect::new(chip.x + 9.0, chip.y + 4.0, 14.0, 14.0), t.accent, 1.0);
                self.gfx.text("Preview", Font::UiStrong, Rect::new(chip.x + 32.0, 0.0, lw, HEADER_H), t.text_muted, Align::Left);
                let b = Rect::new(chip.right() - 22.0, chip.y + 2.0, 18.0, 18.0);
                let hot = self.hovered(b);
                if hot {
                    self.gfx.fill(b, t.active);
                }
                self.gfx.icon(Icon::Close, b.inset(5.0, 5.0), if hot { t.text } else { t.text_dim }, 1.0);
                self.hits.push((b, Target::PreviewClose));
            }
        }

        // Eye chip: markdown preview for .md files.
        if md {
            let eye = Rect::new(pill_x - 32.0, HEADER_H / 2.0 - 11.0, 26.0, 22.0);
            let hot = self.hovered(eye);
            let on = self.md_preview;
            self.gfx.fill(eye, if hot { t.hover } else { t.editor_bg });
            self.gfx.sketch_rect(eye, if on { t.accent.alpha(0.7) } else if hot { t.text_muted } else { t.border_strong }, 1.0, 9);
            self.gfx.icon(Icon::Eye, Rect::new(eye.x + 6.0, eye.y + 4.0, 14.0, 14.0), if on { t.accent } else if hot { t.text } else { t.text_muted }, 1.0);
            self.hits.push((eye, Target::PreviewToggle));
        }

        // Ctrl K pill.
        let pill = Rect::new(pill_x, HEADER_H / 2.0 - 11.0, pill_w, 22.0);
        let hot = self.hovered(pill);
        self.gfx.fill(pill, if hot { t.hover } else { t.editor_bg });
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
        // A quiet plate so the lights read over scrolled text.
        self.gfx.fill(Rect::new(x0 + 4.0, HEADER_H / 2.0 - 11.0, 3.0 * LIGHT_HIT_W - 8.0, 22.0), t.editor_bg);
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
        // Selection stats: cursors, lines spanned, chars (and words for
        // prose-sized selections), across every selection.
        let chars = ed.selected_chars();
        if ed.sels.len() > 1 {
            pos.push_str(&format!(" · {} cursors", ed.sels.len()));
        }
        if chars > 0 {
            let rope = &ed.buffer.rope;
            let lines: usize = ed
                .sels
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| {
                    let a = rope.char_to_line(s.start());
                    let b = rope.char_to_line(s.end());
                    let b = if b > a && rope.line_to_char(b) == s.end() { b - 1 } else { b };
                    b - a + 1
                })
                .sum();
            if lines > 1 {
                pos.push_str(&format!(" · {} lines", group(lines)));
            }
            pos.push_str(&format!(" · {} chars", group(chars)));
            if ed.sels.len() == 1 && chars < 200_000 {
                let words = ed.buffer.slice_string(ed.primary_sel().range()).split_whitespace().count();
                if words > 1 {
                    pos.push_str(&format!(" · {} words", group(words)));
                }
            }
        }
        let mut items: Vec<(String, StatusItem)> = vec![(pos, StatusItem::Position)];
        let zoom = (self.settings.font_size / super::session::Settings::default().font_size * 100.0).round() as i32;
        if doc.disk_read_only() {
            items.push(("read-only".to_string(), StatusItem::Info));
        }
        if expanded {
            let lines = ed.buffer.len_lines();
            let bytes = ed.buffer.rope.len_bytes() as f64;
            let size = if bytes < 1024.0 {
                format!("{bytes} B")
            } else if bytes < 1024.0 * 1024.0 {
                format!("{:.1} KB", bytes / 1024.0)
            } else {
                format!("{:.1} MB", bytes / 1024.0 / 1024.0)
            };
            items.push((format!("{} lines", group(lines)), StatusItem::Info));
            items.push((size, StatusItem::Info));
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
        // Logs offer a live tail; any followed file shows it's live.
        if doc.follow {
            items.push(("● live".to_string(), StatusItem::Follow));
        } else if ed.lang.id == "log" && doc.path.is_some() {
            items.push(("follow".to_string(), StatusItem::Follow));
        }
        // The three pages (source control, terminal, agent): icon chips at
        // the front, always there, each one toggles its page.
        let git_chip = self.git_chip();
        let term_chip = self.term_chip();
        let agent_chip = self.agent_chip();
        items.insert(0, (agent_chip.0.clone(), StatusItem::Agent));
        items.insert(0, (term_chip.0.clone(), StatusItem::Terminal));
        if let Some((branch, _)) = &git_chip {
            items.insert(0, (branch.clone(), StatusItem::Branch));
        }
        items.push((ed.lang.name.to_lowercase(), StatusItem::Language));

        // Each item is its own hand-drawn chip, like the header.
        let mut x = band.right() - 14.0;
        for (k, (label, target)) in items.into_iter().rev().enumerate() {
            // Icon chips: icon, a fixed gap, then the text (or the icon alone).
            let icon = match target {
                StatusItem::Branch => Some(Icon::Branch),
                StatusItem::Terminal => Some(Icon::Terminal),
                StatusItem::Agent => Some(Icon::Robot),
                _ => None,
            };
            let text_w = if label.is_empty() { 0.0 } else { self.gfx.measure(&label, Font::UiSmall) };
            let w = match icon {
                Some(_) if label.is_empty() => 28.0,
                Some(_) => text_w + 16.0 + 17.0,
                None => text_w + 16.0,
            };
            x -= w;
            let r = Rect::new(x, self.size.1 - 7.0 - 22.0, w, 22.0);
            let hot = self.hovered(r) && target != StatusItem::Info;
            self.gfx.fill(r, if hot { t.hover } else { t.editor_bg });
            self.gfx.sketch_rect(r, if hot { t.text_muted } else { t.border_strong }, 1.0, 41 + k as u32);
            let live = target == StatusItem::Follow && self.docs[self.active].follow;
            let ink = if live {
                t.accent
            } else if matches!(target, StatusItem::Agent | StatusItem::Terminal | StatusItem::Branch) {
                let c = match target {
                    StatusItem::Agent => agent_chip.1,
                    StatusItem::Terminal => term_chip.1,
                    _ => git_chip.as_ref().map(|g| g.1).unwrap_or(t.text_dim),
                };
                if hot && c == t.text_dim { t.text_muted } else { c }
            } else if hot || expanded {
                t.text_muted
            } else {
                t.text_dim
            };
            match icon {
                Some(ic) => {
                    // Centered on the text's x-height, not the line box.
                    let ix = if label.is_empty() { r.x + (r.w - 12.0) / 2.0 } else { r.x + 8.0 };
                    self.gfx.icon(ic, Rect::new(ix, r.y + 6.0, 12.0, 12.0), ink, 1.0);
                    if !label.is_empty() {
                        self.gfx.text(&label, Font::UiSmall, Rect::new(r.x + 25.0, r.y, text_w + 2.0, r.h), ink, Align::Left);
                    }
                }
                None => self.gfx.text(&label, Font::UiSmall, r, ink, Align::Center),
            }
            self.hits.push((r, Target::Status(target)));
            x -= 6.0;
        }
        if let Some(msg) = self.status.clone() {
            let w = (self.gfx.measure(&msg, Font::UiSmall) + 16.0).min((x - band.x - 24.0).max(0.0));
            let toast = Rect::new(band.x + 10.0, self.size.1 - 7.0 - 22.0, w, 22.0);
            self.gfx.fill(toast, t.editor_bg);
            self.gfx.sketch_rect(toast, t.border_strong, 1.0, 40);
            self.gfx.text(&msg, Font::UiSmall, toast.inset(8.0, 0.0), t.text_muted, Align::Left);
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
        // The breadcrumb chip turns into the menu, in place.
        let x0 = self.pane_rects().0.x + 10.0;
        let widths: Vec<f32> = MENU_BAR.iter().map(|(n, _)| self.gfx.measure(n, Font::Ui) + 18.0).collect();
        let strip = Rect::new(x0, HEADER_H / 2.0 - 11.0, widths.iter().sum::<f32>() + 8.0, 22.0);
        self.gfx.fill(strip, t.editor_bg);
        self.gfx.sketch_rect(strip, t.accent.alpha(0.6), 1.0, 5);
        let mut x = strip.x + 4.0;
        for (i, (name, _)) in MENU_BAR.iter().enumerate() {
            let r = Rect::new(x, strip.y + 2.0, widths[i], strip.h - 4.0);
            if open == Some(i) {
                self.gfx.fill(r, t.active);
            } else if self.hovered(r) {
                self.gfx.fill(r, t.hover);
            }
            self.gfx.text(name, Font::Ui, r, if open == Some(i) { t.text } else { t.text_muted }, Align::Center);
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
            self.gfx.fill(Rect::new(tx, card.y + 11.0, 6.0, 6.0), t.text);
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

        // Header: filter box (branding lives at the bottom), pin.
        // Filter box and pin share one row: same height, same top, 14px margins.
        let row_y = (HEADER_H - 24.0) / 2.0 + 2.0;
        let pin = Rect::new(RAIL_W - 14.0 - 24.0, row_y, 24.0, 24.0);
        let fbox = Rect::new(14.0, row_y, pin.x - 8.0 - 14.0, 24.0);
        let focused = self.focus == Focus::RailFilter && self.focused;
        self.gfx.fill(fbox, if focused || self.hovered(fbox) { t.hover } else { t.rail_bg });
        self.gfx.sketch_rect(fbox, if focused { t.accent.alpha(0.8) } else { t.border_strong }, 1.0, 31);
        self.gfx.icon(Icon::Search, Rect::new(fbox.x + 8.0, fbox.y + 6.0, 12.0, 12.0), t.text_dim, 0.9);
        let caret = self.caret_on;
        self.rail_filter.paint_plain(&self.gfx, &t, Rect::new(fbox.x + 24.0, fbox.y, fbox.w - 28.0, fbox.h), focused, caret);
        self.hits.push((fbox, Target::RailFilter));
        let pin_hot = self.hovered(pin);
        self.gfx.fill(pin, if pin_hot { t.hover } else { t.rail_bg });
        self.gfx.sketch_rect(pin, if self.rail_pinned { t.accent.alpha(0.7) } else { t.border_strong }, 1.0, 32);
        let pin_color = if self.rail_pinned { t.accent } else if pin_hot { t.text } else { t.text_dim };
        self.gfx.icon(Icon::Pin, pin.inset(5.0, 5.0), pin_color, 1.0);
        self.hits.push((pin, Target::RailPin));

        // One explorer, two sections (like VS Code): open files, then the folder.
        let mut y = HEADER_H + 10.0;
        y = self.rail_section_header(y, "OPEN", self.open_collapsed, 0, &[(Icon::Plus, Target::NewTab)]);
        if !self.open_collapsed {
            let folder_shown = !self.folder_collapsed && self.folder.is_some();
            let room = h - y - 8.0 - SECTION_H - if self.folder_collapsed { 0.0 } else { RAIL_ROW_H };
            let max_h = if folder_shown { (room * 0.42).max(RAIL_ROW_H * 2.0) } else { room.max(RAIL_ROW_H) };
            let list_h = self.paint_open_list(y, max_h);
            y += list_h + 8.0;
        }
        let folder_name = self.folder.as_ref().map(|f| f.name().to_uppercase()).unwrap_or_else(|| "FOLDER".into());
        let buttons: Vec<(Icon, Target)> = if self.folder.is_some() {
            vec![(Icon::Folder, Target::RailOpenFolder), (Icon::Close, Target::CloseFolder)]
        } else {
            vec![(Icon::Folder, Target::RailOpenFolder)]
        };
        y = self.rail_section_header(y, &folder_name, self.folder_collapsed, 1, &buttons);
        if !self.folder_collapsed {
            y += self.paint_tree(y, h - y - 8.0);
        }
        self.paint_rail_brand(y, h);
    }

    /// Big, quiet branding in the rail's free space (only when there's room).
    fn paint_rail_brand(&mut self, content_end: f32, h: f32) {
        let t = self.theme.clone();
        let block_h = 64.0 + 12.0 + 40.0 + 10.0 + 34.0 + 10.0 + 22.0 + 30.0;
        if h - content_end < block_h + 24.0 {
            return;
        }
        let top = h - block_h;
        let cx = RAIL_W / 2.0;
        self.gfx.push_fade(0.8, 0.0, 0.0);
        self.gfx.draw_bgra(BRAND, Rect::new(cx - 32.0, top, 64.0, 64.0));
        let wy = top + 76.0;
        self.gfx.text("notepad-rs", Font::Display, Rect::new(0.0, wy, RAIL_W, 40.0), t.text_muted, Align::Center);
        // Hand-drawn orange stroke under the wordmark.
        let ww = self.gfx.measure("notepad-rs", Font::Display);
        self.gfx.sketch_line(cx - ww / 2.0 + 6.0, cx + ww / 2.0 - 6.0, wy + 42.0, t.accent.alpha(0.75), 1.8, 77);
        self.gfx.text("a mini Notepad++", Font::UiSmall, Rect::new(0.0, wy + 52.0, RAIL_W, 16.0), t.text_dim, Align::Center);
        self.gfx.text("a very lite Zed", Font::UiSmall, Rect::new(0.0, wy + 68.0, RAIL_W, 16.0), t.text_dim, Align::Center);
        let v = format!("v{}", env!("CARGO_PKG_VERSION"));
        let vw = self.gfx.measure(&v, Font::UiSmall) + 16.0;
        let vr = Rect::new(cx - vw / 2.0, wy + 94.0, vw, 20.0);
        self.gfx.sketch_rect(vr, t.border_strong, 1.0, 78);
        self.gfx.text(&v, Font::UiSmall, vr, t.text_dim, Align::Center);
        self.gfx.pop_fade();
    }

    /// A collapsible section header with small action buttons; returns the
    /// y below it.
    fn rail_section_header(&mut self, y: f32, label: &str, collapsed: bool, section: u8, buttons: &[(Icon, Target)]) -> f32 {
        let t = self.theme.clone();
        // A chip like the header's: icon, label, actions inside.
        let r = Rect::new(14.0, y + 3.0, RAIL_W - 28.0, 24.0);
        let hot = self.hovered(r);
        self.gfx.fill(r, if hot { t.hover } else { t.rail_bg });
        self.gfx.sketch_rect(r, if hot { t.text_muted } else { t.border_strong }, 1.0, 50 + section as u32);
        let icon = match (section, collapsed) {
            (0, _) => Icon::Files,
            (_, false) => Icon::FolderOpen,
            (_, true) => Icon::Folder,
        };
        let ink = if collapsed { t.text_dim } else { t.text_muted };
        self.gfx.icon(icon, Rect::new(r.x + 8.0, r.y + 5.0, 14.0, 14.0), ink, 1.0);
        self.gfx.text(label, Font::UiSmall, Rect::new(r.x + 30.0, r.y, r.w - 90.0, r.h), if hot { t.text } else { ink }, Align::Left);
        self.hits.push((r, Target::RailSection(section)));
        let mut bx = r.right() - 22.0;
        for (icon, target) in buttons.iter().rev() {
            let b = Rect::new(bx, r.y + 3.0, 18.0, 18.0);
            let bh = self.hovered(b);
            if bh {
                self.gfx.fill(b, t.active);
            }
            self.gfx.icon(*icon, b.inset(4.0, 4.0), if bh { t.text } else if hot { t.text_muted } else { t.text_dim }, 1.0);
            self.hits.push((b, *target));
            bx -= 20.0;
        }
        y + SECTION_H
    }

    /// Open files (split pairs joined). Returns the height used.
    fn paint_open_list(&mut self, top: f32, max_h: f32) -> f32 {
        let t = self.theme.clone();
        enum Row {
            One(usize),
            Pair(usize, usize),
        }
        let other_idx = self.split.as_ref().and_then(|s| self.docs.iter().position(|d| d.id == s.other));
        let pair = other_idx.filter(|oi| *oi != self.active).map(|oi| {
            let right = self.split.as_ref().map(|s| s.focus_right).unwrap_or(true);
            if right { (oi, self.active) } else { (self.active, oi) }
        });
        let filter = self.rail_filter.text().to_lowercase();
        let mut rows = Vec::new();
        for i in 0..self.docs.len() {
            if !filter.is_empty() {
                if self.docs[i].title().to_lowercase().contains(&filter) {
                    rows.push(Row::One(i));
                }
                continue;
            }
            match pair {
                Some((l, r)) if i == l.min(r) => rows.push(Row::Pair(l, r)),
                Some((l, r)) if i == l.max(r) => {}
                _ => rows.push(Row::One(i)),
            }
        }
        let same_doc_split = other_idx == Some(self.active);
        let list_h = (rows.len() as f32 * RAIL_ROW_H).min(max_h);
        let max_scroll = (rows.len() as f32 * RAIL_ROW_H - list_h).max(0.0);
        self.rail_scroll = self.rail_scroll.clamp(0.0, max_scroll);
        self.gfx.push_clip(Rect::new(0.0, top, RAIL_W, list_h));
        for (k, row) in rows.iter().enumerate() {
            let y = top + k as f32 * RAIL_ROW_H - self.rail_scroll;
            if y + RAIL_ROW_H < top || y > top + list_h {
                continue;
            }
            let r = Rect::new(14.0, y, RAIL_W - 28.0, RAIL_ROW_H);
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
                            self.gfx.fill(Rect::new(tx, hr.y + hr.h / 2.0 - 3.0, 6.0, 6.0), if focused { t.text } else { t.text_muted });
                            tx += 11.0;
                        }
                        self.gfx.text(&doc.title(), Font::Ui, Rect::new(tx, hr.y, hr.right() - tx - 4.0, hr.h), if focused { t.text } else { t.text_muted }, Align::Left);
                        self.hits.push((hr, Target::Tab(di)));
                    }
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
                    let ink = if active { t.text } else { t.text_muted };
                    self.gfx.icon(Icon::File, Rect::new(r.x + 10.0, r.y + 8.0, 14.0, 14.0), if active { t.text_muted } else { t.text_dim }, 1.0);
                    if doc.is_dirty() {
                        // Unsaved: a small accent badge on the file icon.
                        self.gfx.fill(Rect::new(r.x + 20.0, r.y + 6.0, 6.0, 6.0), t.accent);
                    }
                    let code = doc.path.as_ref().and_then(|p| self.tree_git.as_ref().and_then(|g| g.1.get(p).copied()));
                    let ink = code.map(|c| super::git_page::status_color(&t, c)).unwrap_or(ink);
                    self.gfx.text(&doc.title(), Font::Ui, Rect::new(r.x + 32.0, r.y, r.w - 118.0, r.h), ink, Align::Left);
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
        list_h
    }

    /// The folder tree (or an Open Folder row when none is open).
    /// The folder tree; returns the height it used.
    fn paint_tree(&mut self, top: f32, height: f32) -> f32 {
        let t = self.theme.clone();
        let Some(tree) = self.folder.as_mut() else {
            let r = Rect::new(14.0, top + 2.0, RAIL_W - 28.0, RAIL_ROW_H);
            let hot = self.mouse.map(|(x, y)| r.contains(x, y)).unwrap_or(false);
            if hot {
                self.gfx.fill(r, t.hover);
            }
            self.gfx.icon(Icon::Folder, Rect::new(r.x + 10.0, r.y + 8.0, 14.0, 14.0), if hot { t.text } else { t.text_muted }, 1.0);
            self.gfx.text("Open Folder…", Font::Ui, Rect::new(r.x + 32.0, r.y, 160.0, r.h), if hot { t.text } else { t.text_muted }, Align::Left);
            self.hits.push((r, Target::RailOpenFolder));
            self.tree_rows.clear();
            return RAIL_ROW_H + 4.0;
        };
        let filter = self.rail_filter.text();
        let query = filter.trim();
        // Rows are cached in the tree; only the visible window is cloned.
        let rows: &[super::folder::TreeRow] = if query.is_empty() {
            tree.rows(4000)
        } else {
            match tree.filter(query) {
                Some(rows) => rows,
                None => {
                    self.gfx.text("Indexing files…", Font::UiSmall, Rect::new(22.0, top, RAIL_W - 44.0, RAIL_ROW_H), t.text_dim, Align::Left);
                    self.tree_rows.clear();
                    return RAIL_ROW_H + 4.0;
                }
            }
        };
        let total = rows.len();
        let row_h = 26.0;
        let height = height.max(row_h);
        let max_scroll = (total as f32 * row_h - height).max(0.0);
        self.tree_scroll = self.tree_scroll.clamp(0.0, max_scroll);
        let first = ((self.tree_scroll / row_h).floor() as usize).min(total);
        let end = (first + (height / row_h).ceil() as usize + 1).min(total);
        let visible: Vec<super::folder::TreeRow> = rows[first..end].to_vec();
        let filtering = !query.is_empty();
        let root = tree.root.clone();
        if filtering && total == 0 {
            self.gfx.text("No matching files", Font::UiSmall, Rect::new(22.0, top, RAIL_W - 44.0, RAIL_ROW_H), t.text_dim, Align::Left);
            self.tree_rows.clear();
            return RAIL_ROW_H + 4.0;
        }
        let active_path = self.docs[self.active].path.clone();
        self.gfx.push_clip(Rect::new(0.0, top, RAIL_W, height));
        for (j, row) in visible.iter().enumerate() {
            let k = first + j;
            let y = top + k as f32 * row_h - self.tree_scroll;
            if y + row_h < top || y > top + height {
                continue;
            }
            let r = Rect::new(14.0, y, RAIL_W - 28.0, row_h);
            let hot = self.hovered(r);
            let current = active_path.as_deref() == Some(row.path.as_path());
            if current {
                self.gfx.fill(r, t.active);
            } else if hot {
                self.gfx.fill(r, t.hover);
            }
            let x = r.x + 8.0 + row.depth as f32 * 14.0;
            let icon = match (row.is_dir, row.expanded) {
                (true, true) => Icon::FolderOpen,
                (true, false) => Icon::Folder,
                _ => Icon::File,
            };
            self.gfx.icon(icon, Rect::new(x, r.y + 6.0, 14.0, 14.0), if row.is_dir { t.text_muted } else { t.text_dim }, 1.0);
            let label = row.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            // Git: changed files carry their letter and tinted name;
            // folders holding changes get a dot.
            let code = self.tree_git.as_ref().and_then(|g| g.1.get(&row.path).copied());
            let dirty_dir = row.is_dir && self.tree_git.as_ref().map(|g| g.2.contains(&row.path)).unwrap_or(false);
            let color = match code {
                Some(c) => super::git_page::status_color(&t, c),
                None if current || hot => t.text,
                None => t.text_muted,
            };
            let label_x = x + 22.0;
            self.gfx.text(&label, Font::Ui, Rect::new(label_x, r.y, r.right() - label_x - 90.0, r.h), color, Align::Left);
            if let Some(c) = code {
                let lb = Rect::new(r.right() - 22.0, r.y + (r.h - 16.0) / 2.0, 16.0, 16.0);
                self.gfx.sketch_rect(lb, color.alpha(0.55), 1.0, 61 + k as u32);
                self.gfx.text(&c.to_string(), Font::UiSmall, lb, color, Align::Center);
            } else if dirty_dir && !(hot && row.is_dir) {
                self.gfx.fill(Rect::new(r.right() - 16.5, r.y + r.h / 2.0 - 2.5, 5.0, 5.0), t.git_modified.alpha(0.8));
            }
            if filtering {
                let rel = row.path.parent().and_then(|p| p.strip_prefix(&root).ok()).map(|p| p.display().to_string()).unwrap_or_default();
                self.gfx.text(&rel, Font::UiSmall, Rect::new(r.right() - 116.0, r.y, 88.0, r.h), t.text_dim, Align::Right);
            }
            self.hits.push((r, Target::TreeRow(k)));
            // Hovered folder: open a terminal there.
            if row.is_dir && hot && !filtering {
                let b = Rect::new(r.right() - 24.0, r.y + (r.h - 18.0) / 2.0, 18.0, 18.0);
                let bh = self.hovered(b);
                if bh {
                    self.gfx.fill(b, t.active);
                    self.gfx.sketch_rect(b, t.text_muted, 1.0, 90 + k as u32);
                }
                self.gfx.icon(Icon::Terminal, Rect::new(b.x + 3.0, b.y + 3.0, 12.0, 12.0), if bh { t.accent } else { t.text_dim }, 1.0);
                self.hits.push((b, Target::TreeTerminal(k)));
            }
        }
        self.gfx.pop_clip();
        let used = (total as f32 * row_h).min(height);
        self.tree_rows = visible;
        self.tree_first = first;
        used
    }
}
