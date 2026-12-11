//! Welcome / About page: the one place with branding. Opens on first run
//! and from "Welcome / About" (command bar, View menu).

use super::commands::{self, Command};
use super::{App, Target};
use crate::gfx::{Align, Font, Icon, Rect};
use crate::text::syntax;

static BRAND: &[u8] = include_bytes!("../../assets/brand/icon-128.bgra");

/// Start actions shown on the page.
pub const ACTIONS: &[(Icon, &str, Command)] = &[
    (Icon::Plus, "New file", Command::NewTab),
    (Icon::Folder, "Open file…", Command::Open),
    (Icon::Search, "Go to file", Command::QuickOpen),
    (Icon::ChevronRight, "Command palette", Command::CommandPalette),
    (Icon::Files, "Settings", Command::OpenSettingsFile),
];

const TIPS: &[(&str, &str)] = &[
    ("Left edge", "hover to see open files · Ctrl+B pins them"),
    ("Ctrl K", "files, > commands, : line, / find"),
    ("Ctrl \\", "split · drag a file onto the page to split"),
    ("Ctrl D", "add the next match as another cursor"),
    ("Alt", "shows the classic menu"),
];

impl App {
    pub(super) fn open_welcome(&mut self) {
        if let Some(i) = self.docs.iter().position(|d| d.welcome) {
            self.active = i;
            return;
        }
        let id = self.new_id();
        self.docs.push(super::document::Document::welcome_page(id));
        self.active = self.docs.len() - 1;
    }

    /// Paint the page into `r`; `interactive` records hit regions.
    pub(super) fn paint_welcome(&mut self, r: Rect, interactive: bool) {
        let t = self.theme.clone();
        self.gfx.fill(r, t.editor_bg);
        let col_w = (r.w - 64.0).min(620.0).max(240.0);
        let x = (r.x + (r.w - col_w) / 2.0).round();
        let mut y = r.y + ((r.h - 520.0) / 2.5).max(24.0);

        // Brand.
        self.gfx.draw_bgra(BRAND, Rect::new(x, y, 64.0, 64.0));
        self.gfx.text("notepad-rs", Font::Display, Rect::new(x + 82.0, y + 2.0, col_w - 82.0, 44.0), t.text, Align::Left);
        self.gfx.text(
            "A mini Notepad++ that feels like a very lite Zed.",
            Font::Ui,
            Rect::new(x + 84.0, y + 44.0, col_w - 84.0, 22.0),
            t.text_muted,
            Align::Left,
        );
        y += 92.0;
        let version = format!(
            "version {} · native Win32 + Direct2D · {} languages",
            env!("CARGO_PKG_VERSION"),
            syntax::LANGS.len()
        );
        self.gfx.text(&version, Font::UiSmall, Rect::new(x, y, col_w, 18.0), t.text_dim, Align::Left);
        y += 34.0;
        self.gfx.fill(Rect::new(x, y, col_w, 1.0), t.border);
        y += 22.0;

        // Two columns: Start | Recent.
        let half = (col_w - 32.0) / 2.0;
        let (lx, rx) = (x, x + half + 32.0);
        self.gfx.text("Start", Font::Heading, Rect::new(lx, y, half, 20.0), t.text, Align::Left);
        self.gfx.text("Recently closed", Font::Heading, Rect::new(rx, y, half, 20.0), t.text, Align::Left);
        let rows_y = y + 28.0;
        for (k, (icon, label, cmd)) in ACTIONS.iter().enumerate() {
            let row = Rect::new(lx - 8.0, rows_y + k as f32 * 30.0, half + 8.0, 28.0);
            let hot = interactive && self.hovered(row);
            if hot {
                self.gfx.fill(row, t.hover);
            }
            self.gfx.icon(*icon, Rect::new(row.x + 8.0, row.y + 7.0, 14.0, 14.0), if hot { t.text } else { t.text_muted }, 1.0);
            self.gfx.text(label, Font::Ui, Rect::new(row.x + 32.0, row.y, row.w - 120.0, row.h), if hot { t.text } else { t.text_muted }, Align::Left);
            self.gfx.text(&commands::key_hint(*cmd), Font::UiSmall, Rect::new(row.right() - 96.0, row.y, 88.0, row.h), t.text_dim, Align::Right);
            if interactive {
                self.hits.push((row, Target::WelcomeAction(k)));
            }
        }
        let recent: Vec<(usize, std::path::PathBuf)> = self.closed.iter().cloned().enumerate().rev().take(5).collect();
        if recent.is_empty() {
            self.gfx.text("Nothing yet", Font::Ui, Rect::new(rx, rows_y, half, 28.0), t.text_dim, Align::Left);
        }
        for (n, (k, p)) in recent.into_iter().enumerate() {
            let row = Rect::new(rx - 8.0, rows_y + n as f32 * 30.0, half + 8.0, 28.0);
            let hot = interactive && self.hovered(row);
            if hot {
                self.gfx.fill(row, t.hover);
            }
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let dir = p.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            self.gfx.text(&name, Font::Ui, Rect::new(row.x + 8.0, row.y, row.w - 100.0, row.h), if hot { t.text } else { t.text_muted }, Align::Left);
            self.gfx.text(&dir, Font::UiSmall, Rect::new(row.right() - 96.0, row.y, 88.0, row.h), t.text_dim, Align::Right);
            if interactive {
                self.hits.push((row, Target::RailRecent(k)));
            }
        }

        // Tips.
        let mut ty = rows_y + ACTIONS.len() as f32 * 30.0 + 26.0;
        self.gfx.fill(Rect::new(x, ty, col_w, 1.0), t.border);
        ty += 20.0;
        for (key, tip) in TIPS {
            let kw = self.gfx.measure(key, Font::UiSmall) + 14.0;
            let kr = Rect::new(x, ty + 3.0, kw, 20.0);
            self.gfx.sketch_rect(kr, t.border_strong, 1.0, kw as u32);
            self.gfx.text(key, Font::UiSmall, kr, t.text_muted, Align::Center);
            self.gfx.text(tip, Font::Ui, Rect::new(x + kw + 12.0, ty, col_w - kw - 12.0, 26.0), t.text_dim, Align::Left);
            ty += 30.0;
        }
    }
}
