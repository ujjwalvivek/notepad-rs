//! Every user action is a `Command`. One table gives each its label and
//! key bindings; the keymap, menus and the command palette all read it.

use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::platform::window::Mods;
use crate::text::encoding::{Encoding, Eol};
use crate::ui::theme::ThemeName;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    // File
    NewTab,
    Open,
    Save,
    SaveAs,
    SaveAll,
    CloseTab,
    CloseOtherTabs,
    ReopenClosed,
    Exit,
    // Edit
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Find,
    Replace,
    FindNext,
    FindPrev,
    GotoLine,
    ToggleComment,
    DuplicateLine,
    DeleteLine,
    MoveLineUp,
    MoveLineDown,
    Indent,
    Outdent,
    UpperCase,
    LowerCase,
    TitleCase,
    SnakeCase,
    CamelCase,
    Base64Encode,
    Base64Decode,
    UrlEncode,
    UrlDecode,
    TrimTrailing,
    // Selection
    SelectLine,
    ExpandSelection,
    ShrinkSelection,
    SelectNextOccurrence,
    SelectAllOccurrences,
    AddCaretAbove,
    AddCaretBelow,
    // View
    CommandPalette,
    QuickOpen,
    ToggleRail,
    ShowMenu,
    ToggleWrap,
    ToggleWhitespace,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleTheme,
    SetTheme(ThemeName),
    ToggleSecrets,
    ToggleSticky,
    SourceControl,
    Agent,
    Terminal,
    GotoSymbol,
    ToggleFollow,
    FormatJson,
    MinifyJson,
    InsertDateTime,
    Fold,
    Unfold,
    FoldAll,
    UnfoldAll,
    ToggleBookmark,
    NextBookmark,
    PrevBookmark,
    NextTab,
    PrevTab,
    ToggleRestoreSession,
    OpenSettingsFile,
    ToggleSplit,
    FocusOtherPane,
    // Document (parameterized; from status bar popups / palette)
    SetLanguage(&'static str),
    SetEol(Eol),
    SetEncoding(Encoding),
    SetIndent(bool, usize),
    ReopenWithEncoding(Encoding),
    About,
    ReplaceNotepad,
    ExplorerMenu,
    OpenFolder,
    FindInFolder,
    ToggleMarkdownPreview,
    CopyPath,
    RevealInExplorer,
    /// Switch to terminal session `n` (the "+N" chip's menu).
    TermSession(usize),
}

pub struct CommandInfo {
    pub cmd: Command,
    pub label: &'static str,
    pub keys: &'static [&'static str],
}

macro_rules! cmds {
    ($($cmd:expr, $label:expr, [$($key:expr),*];)*) => {
        &[$(CommandInfo { cmd: $cmd, label: $label, keys: &[$($key),*] }),*]
    };
}

use Command::*;

pub static COMMANDS: &[CommandInfo] = cmds! {
    NewTab, "New Tab", ["ctrl+n", "ctrl+t"];
    Open, "Open File…", ["ctrl+o"];
    Save, "Save", ["ctrl+s"];
    SaveAs, "Save As…", ["ctrl+shift+s"];
    // No Ctrl+Alt binding: that is AltGr on many layouts (AltGr+S = "ś").
    SaveAll, "Save All", [];
    CloseTab, "Close Tab", ["ctrl+w", "ctrl+f4"];
    CloseOtherTabs, "Close Other Tabs", [];
    ReopenClosed, "Reopen Closed Tab", ["ctrl+shift+t"];
    Exit, "Exit", [];
    Undo, "Undo", ["ctrl+z"];
    Redo, "Redo", ["ctrl+y", "ctrl+shift+z"];
    Cut, "Cut", ["ctrl+x", "shift+delete"];
    Copy, "Copy", ["ctrl+c", "ctrl+insert"];
    Paste, "Paste", ["ctrl+v", "shift+insert"];
    SelectAll, "Select All", ["ctrl+a"];
    Find, "Find…", ["ctrl+f"];
    Replace, "Replace…", ["ctrl+h"];
    FindNext, "Find Next", ["f3"];
    FindPrev, "Find Previous", ["shift+f3"];
    GotoLine, "Go to Line…", ["ctrl+g"];
    ToggleComment, "Toggle Line Comment", ["ctrl+/"];
    DuplicateLine, "Duplicate Line", ["ctrl+shift+d"];
    DeleteLine, "Delete Line", ["ctrl+shift+k"];
    MoveLineUp, "Move Line Up", ["alt+up"];
    MoveLineDown, "Move Line Down", ["alt+down"];
    Indent, "Indent", ["ctrl+]"];
    Outdent, "Outdent", ["ctrl+["];
    UpperCase, "Convert to Uppercase", ["ctrl+shift+u"];
    LowerCase, "Convert to Lowercase", ["ctrl+u"];
    TitleCase, "Convert to Title Case", [];
    SnakeCase, "Convert to snake_case", [];
    CamelCase, "Convert to camelCase", [];
    Base64Encode, "Base64 Encode", [];
    Base64Decode, "Base64 Decode", [];
    UrlEncode, "URL Encode", [];
    UrlDecode, "URL Decode", [];
    TrimTrailing, "Trim Trailing Whitespace", [];
    SelectLine, "Select Line", ["ctrl+l"];
    ExpandSelection, "Expand Selection", ["alt+shift+right"];
    ShrinkSelection, "Shrink Selection", ["alt+shift+left"];
    SelectNextOccurrence, "Add Next Occurrence", ["ctrl+d"];
    SelectAllOccurrences, "Select All Occurrences", ["ctrl+shift+l"];
    AddCaretAbove, "Add Cursor Above", ["ctrl+alt+up"];
    AddCaretBelow, "Add Cursor Below", ["ctrl+alt+down"];
    QuickOpen, "Go to File…", ["ctrl+k", "ctrl+p"];
    CommandPalette, "Command Palette…", ["ctrl+shift+p", "f1"];
    ToggleRail, "Pin File Rail", ["ctrl+b"];
    ShowMenu, "Show Menu", ["f10"];
    ToggleWrap, "Word Wrap", ["alt+z"];
    ToggleWhitespace, "Show Whitespace", [];
    ZoomIn, "Zoom In", ["ctrl+=", "ctrl+shift+=", "ctrl+add"];
    ZoomOut, "Zoom Out", ["ctrl+-", "ctrl+subtract"];
    ZoomReset, "Reset Zoom", ["ctrl+0"];
    ToggleTheme, "Next Theme (Dark / Light / Rose)", [];
    SetTheme(ThemeName::Dark), "Theme: Dark", [];
    SetTheme(ThemeName::Light), "Theme: Light", [];
    SetTheme(ThemeName::Rose), "Theme: Rose", [];
    ToggleSecrets, "Mask Secrets", [];
    ToggleSticky, "Sticky Scroll", [];
    SourceControl, "Source Control", ["ctrl+shift+g"];
    Agent, "Agent (Claude Code / opencode)", ["ctrl+shift+a"];
    Terminal, "Terminal", ["ctrl+`"];
    GotoSymbol, "Go to Symbol…", ["ctrl+shift+o"];
    ToggleFollow, "Follow File (Live Tail)", [];
    FormatJson, "Format JSON", [];
    MinifyJson, "Minify JSON", [];
    InsertDateTime, "Insert Time/Date", ["f5"];
    Fold, "Fold", ["ctrl+shift+["];
    Unfold, "Unfold", ["ctrl+shift+]"];
    FoldAll, "Fold All", ["alt+0"];
    UnfoldAll, "Unfold All", ["alt+shift+0"];
    ToggleBookmark, "Toggle Bookmark", ["ctrl+f2"];
    NextBookmark, "Next Bookmark", ["f2"];
    PrevBookmark, "Previous Bookmark", ["shift+f2"];
    ToggleSplit, "Split Editor Right / Close Split", ["ctrl+\\"];
    FocusOtherPane, "Focus Other Pane", ["f6"];
    NextTab, "Next Tab", ["ctrl+tab", "ctrl+pagedown"];
    PrevTab, "Previous Tab", ["ctrl+shift+tab", "ctrl+pageup"];
    ToggleRestoreSession, "Restore Session on Startup", [];
    OpenSettingsFile, "Open Settings File", ["ctrl+,"];
    SetEol(Eol::Crlf), "Line Endings: CRLF (Windows)", [];
    SetEol(Eol::Lf), "Line Endings: LF (Unix)", [];
    SetEol(Eol::Cr), "Line Endings: CR (Classic Mac)", [];
    SetEncoding(Encoding::Utf8), "Save with Encoding: UTF-8", [];
    SetEncoding(Encoding::Utf8Bom), "Save with Encoding: UTF-8 with BOM", [];
    SetEncoding(Encoding::Utf16Le), "Save with Encoding: UTF-16 LE", [];
    SetEncoding(Encoding::Windows1252), "Save with Encoding: Windows 1252", [];
    SetIndent(false, 2), "Indent Using Spaces: 2", [];
    SetIndent(false, 4), "Indent Using Spaces: 4", [];
    SetIndent(true, 4), "Indent Using Tabs", [];
    About, "About notepad-rs", [];
    ReplaceNotepad, "Replace Windows Notepad…", [];
    ExplorerMenu, "Add to File Explorer…", [];
    OpenFolder, "Open Folder…", [];
    FindInFolder, "Find in Folder…", ["ctrl+shift+f"];
    ToggleMarkdownPreview, "Markdown Preview", ["ctrl+shift+v"];
    CopyPath, "Copy File Path", [];
    RevealInExplorer, "Reveal in File Explorer", [];
};

pub fn info(cmd: Command) -> Option<&'static CommandInfo> {
    COMMANDS.iter().find(|c| c.cmd == cmd)
}

/// Display form of the first key binding ("Ctrl+Shift+S").
pub fn key_hint(cmd: Command) -> String {
    let Some(key) = info(cmd).and_then(|i| i.keys.first()) else { return String::new() };
    key.split('+')
        .map(|part| match part {
            "ctrl" => "Ctrl".to_string(),
            "shift" => "Shift".to_string(),
            "alt" => "Alt".to_string(),
            "pagedown" => "PgDn".to_string(),
            "pageup" => "PgUp".to_string(),
            "add" => "Num+".to_string(),
            "subtract" => "Num-".to_string(),
            k if k.len() == 1 => k.to_uppercase(),
            k => {
                let mut c = k.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn parse_vk(key: &str) -> Option<VIRTUAL_KEY> {
    Some(match key {
        "up" => VK_UP,
        "down" => VK_DOWN,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "tab" => VK_TAB,
        "delete" => VK_DELETE,
        "insert" => VK_INSERT,
        "pageup" => VK_PRIOR,
        "pagedown" => VK_NEXT,
        "=" => VK_OEM_PLUS,
        "-" => VK_OEM_MINUS,
        "/" => VK_OEM_2,
        "[" => VK_OEM_4,
        "]" => VK_OEM_6,
        "," => VK_OEM_COMMA,
        "\\" => VK_OEM_5,
        "`" => VK_OEM_3,
        "add" => VK_ADD,
        "subtract" => VK_SUBTRACT,
        k if k.starts_with('f') && k.len() > 1 => {
            let n: u16 = k[1..].parse().ok()?;
            VIRTUAL_KEY(VK_F1.0 + n - 1)
        }
        k if k.len() == 1 => {
            let c = k.chars().next()?.to_ascii_uppercase();
            if c.is_ascii_alphanumeric() {
                VIRTUAL_KEY(c as u16)
            } else {
                return None;
            }
        }
        _ => return None,
    })
}

/// Find the command bound to (vk, mods).
pub fn lookup(vk: u16, mods: Mods) -> Option<Command> {
    for info in COMMANDS {
        for key in info.keys {
            let mut want = Mods::default();
            let mut code = None;
            for part in key.split('+') {
                match part {
                    "ctrl" => want.ctrl = true,
                    "shift" => want.shift = true,
                    "alt" => want.alt = true,
                    k => code = parse_vk(k),
                }
            }
            // "ctrl++" style keys never occur; '=' etc. are named above.
            if code.map(|c| c.0) == Some(vk) && want == mods {
                return Some(info.cmd);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keymap_resolves() {
        let ctrl = Mods { ctrl: true, ..Default::default() };
        let ctrl_shift = Mods { ctrl: true, shift: true, alt: false };
        assert_eq!(lookup(b'S' as u16, ctrl), Some(Command::Save));
        assert_eq!(lookup(b'S' as u16, ctrl_shift), Some(Command::SaveAs));
        assert_eq!(lookup(VK_F3.0, Mods::default()), Some(Command::FindNext));
        assert_eq!(lookup(VK_OEM_2.0, ctrl), Some(Command::ToggleComment));
        assert_eq!(key_hint(Command::SaveAs), "Ctrl+Shift+S");
    }

    #[test]
    fn every_binding_parses() {
        for info in COMMANDS {
            for key in info.keys {
                let last = key.rsplit('+').next().unwrap();
                assert!(parse_vk(last).is_some(), "bad key {key}");
            }
        }
    }
}
