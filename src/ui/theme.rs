//! Design tokens. Dark is GPUI's "Default Dark" (the look of the previous
//! gpui-component editor); Light is its "Default Light"; Rose is drawn from
//! a wine-and-petal wallpaper (deep wine canvas, petal text, rose accent).
//! Everything is squared, flat, 1px-border-defined, Zed-dense.

use crate::gfx::{rgb, rgba, Color};
use crate::text::syntax::Token;

/// The themes on offer (settings.ini `theme =`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ThemeName {
    Dark,
    Light,
    Rose,
}

impl ThemeName {
    pub fn parse(s: &str) -> Option<ThemeName> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "dark" => ThemeName::Dark,
            "light" => ThemeName::Light,
            "rose" => ThemeName::Rose,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ThemeName::Dark => "dark",
            ThemeName::Light => "light",
            ThemeName::Rose => "rose",
        }
    }

    pub fn theme(self) -> Theme {
        match self {
            ThemeName::Dark => Theme::dark(),
            ThemeName::Light => Theme::light(),
            ThemeName::Rose => Theme::rose(),
        }
    }

    pub fn is_dark(self) -> bool {
        self != ThemeName::Light
    }

    /// Canvas color as 0xRRGGBB, for the window class brush before the
    /// first frame (no white flash).
    pub fn canvas_hex(self) -> u32 {
        match self {
            ThemeName::Dark => 0x0A0A0A,
            ThemeName::Light => 0xFFFFFF,
            ThemeName::Rose => 0x1D0E16,
        }
    }

    /// DWM window outline color.
    pub fn border_hex(self) -> u32 {
        match self {
            ThemeName::Dark => 0x262626,
            ThemeName::Light => 0xD4D4D4,
            ThemeName::Rose => 0x4A2839,
        }
    }

    pub fn next(self) -> ThemeName {
        match self {
            ThemeName::Dark => ThemeName::Light,
            ThemeName::Light => ThemeName::Rose,
            ThemeName::Rose => ThemeName::Dark,
        }
    }
}

#[derive(Clone)]
pub struct Theme {
    pub name: ThemeName,
    // Chrome
    /// Neutral ramp (dark): rail 070707 < canvas 0A0A0A < overlay 101010 <
    /// hover 151515 < active 1B1B1B < border 1E1E1E < strong 2A2A2A.
    pub rail_bg: Color,
    pub border: Color,
    pub border_strong: Color,
    pub window_border: Color,
    pub window_border_inactive: Color,
    pub text: Color,
    pub text_muted: Color,
    pub text_dim: Color,
    pub hover: Color,
    pub active: Color,
    pub accent: Color,
    pub accent_text: Color,
    pub danger: Color,
    pub input_bg: Color,
    pub overlay_bg: Color,
    pub shadow: Color,
    pub backdrop: Color,
    pub match_bg: Color,
    pub match_current_bg: Color,
    // Editor
    pub editor_bg: Color,
    pub editor_fg: Color,
    pub active_line: Color,
    pub line_number: Color,
    pub line_number_active: Color,
    pub selection: Color,
    pub selection_inactive: Color,
    pub caret: Color,
    pub indent_guide: Color,
    pub whitespace: Color,
    pub bracket_bg: Color,
    pub word_highlight: Color,
    pub scrollbar_thumb: Color,
    pub scrollbar_thumb_hover: Color,
    pub fold_marker: Color,
    /// Git change markers / diff colors.
    pub git_added: Color,
    pub git_modified: Color,
    pub git_deleted: Color,
    syntax: [Color; 18],
}

impl Theme {
    pub fn dark() -> Theme {
        Theme {
            name: ThemeName::Dark,
            rail_bg: rgb(0x070707),
            border: rgb(0x1E1E1E),
            border_strong: rgb(0x2A2A2A),
            window_border: rgb(0x3A3A3A),
            window_border_inactive: rgb(0x2C2C2C),
            text: rgb(0xE8E8E8),
            text_muted: rgb(0x999999),
            text_dim: rgb(0x5A5A5A),
            hover: rgb(0x151515),
            active: rgb(0x1B1B1B),
            accent: rgb(0xF26A3A),
            accent_text: rgb(0xFFFFFF),
            danger: rgb(0xF87171),
            input_bg: rgb(0x0A0A0A),
            overlay_bg: rgb(0x101010),
            shadow: rgba(0x000000, 0.45),
            backdrop: rgba(0x000000, 0.40),
            match_bg: rgba(0xFACC15, 0.18),
            match_current_bg: rgba(0xFACC15, 0.45),
            editor_bg: rgb(0x0A0A0A),
            editor_fg: rgb(0xCACCCA),
            active_line: rgb(0x111111),
            line_number: rgb(0x4A4A4A),
            line_number_active: rgb(0xD8D8D8),
            selection: rgba(0xF26A3A, 0.28),
            selection_inactive: rgba(0xF26A3A, 0.15),
            caret: rgb(0xFAFAFA),
            indent_guide: rgb(0x181818),
            whitespace: rgba(0x737373, 0.45),
            bracket_bg: rgba(0x737373, 0.30),
            word_highlight: rgba(0xA3A3A3, 0.14),
            scrollbar_thumb: rgba(0x525252, 0.55),
            scrollbar_thumb_hover: rgba(0x737373, 0.75),
            fold_marker: rgb(0x6A6A6A),
            git_added: rgb(0x5DB46A),
            git_modified: rgb(0xD7A64A),
            git_deleted: rgb(0xE5534B),
            syntax: [
                rgb(0xCACCCA), // Text
                rgb(0x87B1F6), // Keyword
                rgb(0xB3C5F3), // Function
                rgb(0xCBA6F7), // Type
                rgb(0xA3E09F), // String
                rgb(0x68DC7C), // Escape
                rgb(0xCC9E00), // Number
                rgb(0xCC9E00), // Constant
                rgb(0x7D7D7D), // Comment
                rgb(0x7FAEF9), // Attribute
                rgb(0xBCC4E0), // Property
                rgb(0x419CFF), // Tag
                rgb(0xCC9E00), // Title
                rgb(0x419CFF), // Special
                rgb(0x9A9C9A), // Punctuation
                rgb(0x419CFF), // Link
                rgb(0xF87171), // Error
                rgb(0xFACC15), // Warning
            ],
        }
    }

    pub fn light() -> Theme {
        Theme {
            name: ThemeName::Light,
            rail_bg: rgb(0xF4F4F4),
            border: rgb(0xE6E6E6),
            border_strong: rgb(0xD6D6D6),
            window_border: rgb(0xBDBDBD),
            window_border_inactive: rgb(0xD4D4D4),
            text: rgb(0x111111),
            text_muted: rgb(0x5A5A5A),
            text_dim: rgb(0xA0A0A0),
            hover: rgb(0xF0F0F0),
            active: rgb(0xE8E8E8),
            accent: rgb(0xD9531F),
            accent_text: rgb(0xFFFFFF),
            danger: rgb(0xDC2626),
            input_bg: rgb(0xFFFFFF),
            overlay_bg: rgb(0xFFFFFF),
            shadow: rgba(0x000000, 0.14),
            backdrop: rgba(0x000000, 0.18),
            match_bg: rgba(0xEAB308, 0.25),
            match_current_bg: rgba(0xEAB308, 0.55),
            editor_bg: rgb(0xFFFFFF),
            editor_fg: rgb(0x1F1F1F),
            active_line: rgb(0xF8F8F8),
            line_number: rgb(0xB4B4B4),
            line_number_active: rgb(0x111111),
            selection: rgba(0xF26A3A, 0.22),
            selection_inactive: rgba(0xF26A3A, 0.12),
            caret: rgb(0x0A0A0A),
            indent_guide: rgb(0xF0F0F0),
            whitespace: rgba(0x737373, 0.40),
            bracket_bg: rgba(0x737373, 0.20),
            word_highlight: rgba(0x737373, 0.12),
            scrollbar_thumb: rgba(0x737373, 0.35),
            scrollbar_thumb_hover: rgba(0x525252, 0.55),
            fold_marker: rgb(0x8A8A8A),
            git_added: rgb(0x2DA44E),
            git_modified: rgb(0xBF8700),
            git_deleted: rgb(0xCF222E),
            syntax: [
                rgb(0x1F1F1F), // Text
                rgb(0x0433FF), // Keyword
                rgb(0x0000A2), // Function
                rgb(0x6F42C1), // Type
                rgb(0x036A07), // String
                rgb(0x036A07), // Escape
                rgb(0x0433FF), // Number
                rgb(0xC5060B), // Constant
                rgb(0x007FFF), // Comment
                rgb(0x957931), // Attribute
                rgb(0x333333), // Property
                rgb(0x0433FF), // Tag
                rgb(0x0433FF), // Title
                rgb(0xC5060B), // Special
                rgb(0x555555), // Punctuation
                rgb(0x0000A2), // Link
                rgb(0xDC2626), // Error
                rgb(0xB45309), // Warning
            ],
        }
    }

    /// Rose: sampled from the wallpaper (wine 280818 / 381828, mauve
    /// 883858, petal D898A8 / F8D8E8). Same ramp logic as Dark, tinted.
    pub fn rose() -> Theme {
        Theme {
            name: ThemeName::Rose,
            rail_bg: rgb(0x140910),
            border: rgb(0x341A28),
            border_strong: rgb(0x4A2839),
            window_border: rgb(0x5E3249),
            window_border_inactive: rgb(0x3E2232),
            text: rgb(0xF6DCE4),
            text_muted: rgb(0xC495A8),
            text_dim: rgb(0x7E5468),
            hover: rgb(0x2A1521),
            active: rgb(0x351A29),
            accent: rgb(0xE58FB0),
            accent_text: rgb(0x2A0F1C),
            danger: rgb(0xFF7A8A),
            input_bg: rgb(0x1D0E16),
            overlay_bg: rgb(0x24121C),
            shadow: rgba(0x0A0206, 0.55),
            backdrop: rgba(0x0A0206, 0.45),
            match_bg: rgba(0xF5C27A, 0.20),
            match_current_bg: rgba(0xF5C27A, 0.45),
            editor_bg: rgb(0x1D0E16),
            editor_fg: rgb(0xEBCFD9),
            active_line: rgb(0x25121C),
            line_number: rgb(0x6A4256),
            line_number_active: rgb(0xF0C8D6),
            selection: rgba(0xE58FB0, 0.26),
            selection_inactive: rgba(0xE58FB0, 0.14),
            caret: rgb(0xFFE4EC),
            indent_guide: rgb(0x2C1623),
            whitespace: rgba(0xC495A8, 0.35),
            bracket_bg: rgba(0xC495A8, 0.25),
            word_highlight: rgba(0xF6DCE4, 0.10),
            scrollbar_thumb: rgba(0x8A5A70, 0.50),
            scrollbar_thumb_hover: rgba(0xB07890, 0.75),
            fold_marker: rgb(0x8E6276),
            git_added: rgb(0x9CC9A4),
            git_modified: rgb(0xF5C27A),
            git_deleted: rgb(0xFF7A8A),
            syntax: [
                rgb(0xEBCFD9), // Text
                rgb(0xF28DB2), // Keyword: hot rose
                rgb(0xF9D2E0), // Function: petal
                rgb(0xD7A8F0), // Type: lilac
                rgb(0xF3C1A6), // String: peach
                rgb(0xFFD9B8), // Escape
                rgb(0xFFB38A), // Number: apricot
                rgb(0xFFB38A), // Constant
                rgb(0x8C6476), // Comment: dusty mauve
                rgb(0xE9A0C0), // Attribute
                rgb(0xE8C4D4), // Property
                rgb(0xF28DB2), // Tag
                rgb(0xFFB8D0), // Title
                rgb(0xC9A0F5), // Special
                rgb(0xB08898), // Punctuation
                rgb(0xF4A9C8), // Link
                rgb(0xFF7A8A), // Error
                rgb(0xF5C27A), // Warning
            ],
        }
    }

    pub fn token(&self, token: Token) -> Color {
        self.syntax[token as usize]
    }
}
