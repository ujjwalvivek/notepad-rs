//! Design tokens. Dark is GPUI's "Default Dark" (the look of the previous
//! gpui-component editor); Light is its "Default Light". Everything is
//! squared, flat, 1px-border-defined, Zed-dense.

use crate::gfx::{rgb, rgba, Color};
use crate::text::syntax::Token;

#[derive(Clone)]
pub struct Theme {
    pub dark: bool,
    // Chrome
    pub title_bg: Color,
    pub title_bg_inactive: Color,
    pub panel_bg: Color,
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
    pub close_hover: Color,
    pub tab_active_bg: Color,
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
    syntax: [Color; 18],
}

impl Theme {
    pub fn dark() -> Theme {
        Theme {
            dark: true,
            title_bg: rgb(0x171717),
            title_bg_inactive: rgb(0x121212),
            panel_bg: rgb(0x171717),
            border: rgb(0x262626),
            border_strong: rgb(0x333333),
            window_border: rgb(0x3A3A3A),
            window_border_inactive: rgb(0x2A2A2A),
            text: rgb(0xFAFAFA),
            text_muted: rgb(0xA3A3A3),
            text_dim: rgb(0x6B6B6B),
            hover: rgb(0x232323),
            active: rgb(0x2B2B2B),
            accent: rgb(0x3B82F6),
            accent_text: rgb(0xFFFFFF),
            danger: rgb(0xF87171),
            close_hover: rgb(0xC42B1C),
            tab_active_bg: rgb(0x0A0A0A),
            input_bg: rgb(0x0A0A0A),
            overlay_bg: rgb(0x171717),
            shadow: rgba(0x000000, 0.45),
            backdrop: rgba(0x000000, 0.40),
            match_bg: rgba(0xFACC15, 0.18),
            match_current_bg: rgba(0xFACC15, 0.45),
            editor_bg: rgb(0x0A0A0A),
            editor_fg: rgb(0xCACCCA),
            active_line: rgb(0x141414),
            line_number: rgb(0x5C5C5C),
            line_number_active: rgb(0xDDDDDD),
            selection: rgba(0x1D4ED8, 0.40),
            selection_inactive: rgba(0x1D4ED8, 0.22),
            caret: rgb(0xFAFAFA),
            indent_guide: rgb(0x1F1F1F),
            whitespace: rgba(0x737373, 0.45),
            bracket_bg: rgba(0x737373, 0.30),
            word_highlight: rgba(0xA3A3A3, 0.14),
            scrollbar_thumb: rgba(0x525252, 0.55),
            scrollbar_thumb_hover: rgba(0x737373, 0.75),
            fold_marker: rgb(0x737373),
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
            dark: false,
            title_bg: rgb(0xF5F5F5),
            title_bg_inactive: rgb(0xFAFAFA),
            panel_bg: rgb(0xF5F5F5),
            border: rgb(0xE5E5E5),
            border_strong: rgb(0xD4D4D4),
            window_border: rgb(0xBDBDBD),
            window_border_inactive: rgb(0xD4D4D4),
            text: rgb(0x0A0A0A),
            text_muted: rgb(0x525252),
            text_dim: rgb(0xA3A3A3),
            hover: rgb(0xEBEBEB),
            active: rgb(0xE0E0E0),
            accent: rgb(0x2563EB),
            accent_text: rgb(0xFFFFFF),
            danger: rgb(0xDC2626),
            close_hover: rgb(0xC42B1C),
            tab_active_bg: rgb(0xFFFFFF),
            input_bg: rgb(0xFFFFFF),
            overlay_bg: rgb(0xFFFFFF),
            shadow: rgba(0x000000, 0.14),
            backdrop: rgba(0x000000, 0.18),
            match_bg: rgba(0xEAB308, 0.25),
            match_current_bg: rgba(0xEAB308, 0.55),
            editor_bg: rgb(0xFFFFFF),
            editor_fg: rgb(0x1F1F1F),
            active_line: rgb(0xF7F7F7),
            line_number: rgb(0xB0B0B0),
            line_number_active: rgb(0x0A0A0A),
            selection: rgba(0x3B82F6, 0.25),
            selection_inactive: rgba(0x3B82F6, 0.14),
            caret: rgb(0x0A0A0A),
            indent_guide: rgb(0xEFEFEF),
            whitespace: rgba(0x737373, 0.40),
            bracket_bg: rgba(0x737373, 0.20),
            word_highlight: rgba(0x737373, 0.12),
            scrollbar_thumb: rgba(0x737373, 0.35),
            scrollbar_thumb_hover: rgba(0x525252, 0.55),
            fold_marker: rgb(0x8A8A8A),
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

    pub fn token(&self, token: Token) -> Color {
        self.syntax[token as usize]
    }
}
