//! Built-in terminal: a shell on ConPTY ([`pty`]) feeding a VT screen
//! ([`screen`]). The app draws it (`app::terminal`); this module knows
//! nothing about the UI.

pub mod pty;
pub mod screen;

use std::path::{Path, PathBuf};

use pty::{Pty, Sink};
use screen::Screen;

/// A selection end: (stable line id, column).
pub type Pos = (u64, usize);

pub struct Session {
    pub id: u64,
    pub screen: Screen,
    parser: vte::Parser,
    pty: Option<Pty>,
    /// Command line and extra environment it was started with (restarts).
    pub cmdline: String,
    env: Vec<(String, String)>,
    /// Short shell name ("pwsh", "cmd").
    pub shell: String,
    pub cwd: PathBuf,
    pub exited: Option<u32>,
    pub error: Option<String>,
    /// Lines scrolled back from the live bottom (0 = following output).
    pub scroll: usize,
    pub sel: Option<(Pos, Pos)>,
    /// Output arrived while the page was hidden.
    pub unseen: bool,
}

impl Session {
    pub fn start(id: u64, launch: Launch, cwd: &Path, cols: usize, rows: usize, sink: Sink) -> Session {
        let mut s = Session {
            id,
            screen: Screen::new(cols, rows),
            parser: vte::Parser::new(),
            pty: None,
            shell: shell_name(&launch.cmdline),
            cmdline: launch.cmdline,
            env: launch.env,
            cwd: cwd.to_path_buf(),
            exited: None,
            error: None,
            scroll: 0,
            sel: None,
            unseen: false,
        };
        s.spawn(sink);
        s
    }

    fn spawn(&mut self, sink: Sink) {
        match Pty::spawn(&self.cmdline, &self.cwd, &self.env, self.screen.cols as u16, self.screen.rows as u16, sink) {
            Ok(p) => {
                self.pty = Some(p);
                self.exited = None;
                self.error = None;
            }
            Err(e) => {
                self.error = Some(e);
                self.exited = Some(u32::MAX);
            }
        }
    }

    /// Start the shell again on the same screen (after it exited).
    pub fn restart(&mut self, sink: Sink) {
        self.pty = None;
        self.feed(b"\r\n");
        self.spawn(sink);
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        let before = self.screen.dropped + self.screen.scrollback.len() as u64;
        self.parser.advance(&mut self.screen, bytes);
        if !self.screen.replies.is_empty() {
            let r = std::mem::take(&mut self.screen.replies);
            self.write(&r);
        }
        // Reading history: keep the same lines in view as output arrives.
        if self.scroll > 0 {
            let after = self.screen.dropped + self.screen.scrollback.len() as u64;
            self.scroll = (self.scroll + after.saturating_sub(before) as usize).min(self.screen.scrollback.len());
        }
    }

    pub fn exit(&mut self, code: u32) {
        self.exited = Some(code);
        self.pty = None;
    }

    pub fn write(&self, bytes: &[u8]) {
        if let Some(p) = &self.pty {
            p.write(bytes);
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        if cols.max(2) == self.screen.cols && rows.max(2) == self.screen.rows {
            return;
        }
        self.screen.resize(cols, rows);
        if let Some(p) = &self.pty {
            p.resize(self.screen.cols as u16, self.screen.rows as u16);
        }
        self.scroll = self.scroll.min(self.screen.scrollback.len());
    }

    /// Paste text the way shells expect: CR line ends, bracketed if asked.
    pub fn paste(&self, text: &str) {
        let body = text.replace("\r\n", "\r").replace('\n', "\r");
        let body: String = body.chars().filter(|&c| c != '\x1b').collect();
        if self.screen.bracketed_paste {
            self.write(format!("\x1b[200~{body}\x1b[201~").as_bytes());
        } else {
            self.write(body.as_bytes());
        }
    }

    /// Index (into scrollback ++ screen) of the first visible row.
    pub fn first_visible(&self) -> usize {
        self.screen.scrollback.len() - self.scroll.min(self.screen.scrollback.len())
    }

    pub fn line_id(&self, index: usize) -> u64 {
        self.screen.dropped + index as u64
    }

    /// Selected text; soft-wrapped lines join without a newline.
    pub fn selection_text(&self) -> String {
        let Some((a, b)) = self.sel else { return String::new() };
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let mut out = String::new();
        let mut id = a.0;
        while id <= b.0 {
            let Some(line) = id.checked_sub(self.screen.dropped).and_then(|i| self.screen.any_line(i as usize)) else {
                id += 1;
                continue;
            };
            let from = if id == a.0 { a.1 } else { 0 };
            let to = if id == b.0 { b.1 + 1 } else { line.cells.len() };
            let text: String = line.cells[from.min(line.cells.len())..to.min(line.cells.len())].iter().filter(|c| c.c != '\0').map(|c| c.c).collect();
            if id == b.0 || !line.wrapped {
                out.push_str(text.trim_end());
            } else {
                out.push_str(&text);
            }
            if id != b.0 && !line.wrapped {
                out.push_str("\r\n");
            }
            id += 1;
        }
        out
    }

    /// Word around (line id, col): selection for a double-click.
    pub fn word_at(&self, pos: Pos) -> (Pos, Pos) {
        let Some(line) = pos.0.checked_sub(self.screen.dropped).and_then(|i| self.screen.any_line(i as usize)) else { return (pos, pos) };
        let word = |c: char| c.is_alphanumeric() || "_-.~/\\:@+%".contains(c);
        let cells = &line.cells;
        let x = pos.1.min(cells.len().saturating_sub(1));
        if !word(cells[x].c) {
            return (pos, pos);
        }
        let mut a = x;
        while a > 0 && (word(cells[a - 1].c) || cells[a - 1].c == '\0') {
            a -= 1;
        }
        let mut b = x;
        while b + 1 < cells.len() && (word(cells[b + 1].c) || cells[b + 1].c == '\0') {
            b += 1;
        }
        ((pos.0, a), (pos.0, b))
    }
}

/// How to start a shell: its command line and extra environment.
pub struct Launch {
    pub cmdline: String,
    pub env: Vec<(String, String)>,
}

const PROMPT_PS1: &str = include_str!("prompt.ps1");

/// The shell's launch: with `own_prompt` off, PowerShell gets our prompt
/// (after the profile) and cmd a matching `PROMPT`; `accent` tints the arrow.
pub fn launch(cmdline: &str, our_prompt: bool, accent: (u8, u8, u8)) -> Launch {
    let (r, g, b) = accent;
    let mut env = vec![
        ("COLORTERM".to_string(), "truecolor".to_string()),
        ("TERM_PROGRAM".to_string(), "notepad-rs".to_string()),
        ("NOTEPAD_ACCENT".to_string(), format!("{r};{g};{b}")),
    ];
    let mut cmdline = cmdline.to_string();
    if our_prompt {
        let name = shell_name(&cmdline);
        let lower = cmdline.to_lowercase();
        let scripted = [" -c ", " -command", " -file", " -encodedcommand", " -noexit"].iter().any(|f| lower.contains(f)) || lower.ends_with(" -c");
        if (name == "pwsh" || name == "powershell") && !scripted {
            let utf16: Vec<u8> = PROMPT_PS1.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            cmdline.push_str(" -NoExit -EncodedCommand ");
            cmdline.push_str(&base64(&utf16));
        } else if name == "cmd" {
            let prompt = format!("$E]133;D$E\\$E]133;A$E\\$E[90m$P$E[0m $E[38;2;{r};{g};{b}m›$E[0m $E]133;B$E\\");
            env.push(("PROMPT".to_string(), prompt));
        }
    }
    Launch { cmdline, env }
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// The shell to run: `terminal_shell` from settings, else PowerShell 7,
/// else Windows PowerShell, else cmd.
pub fn default_shell(setting: &str) -> String {
    if !setting.trim().is_empty() {
        return setting.trim().to_string();
    }
    if find_in_path("pwsh.exe").is_some() {
        "pwsh.exe -NoLogo".into()
    } else if find_in_path("powershell.exe").is_some() {
        "powershell.exe -NoLogo".into()
    } else {
        "cmd.exe".into()
    }
}

fn find_in_path(exe: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(exe)).find(|f| f.is_file()))
}

pub fn shell_name(cmdline: &str) -> String {
    let first = if let Some(rest) = cmdline.strip_prefix('"') { rest.split('"').next().unwrap_or(rest) } else { cmdline.split_whitespace().next().unwrap_or(cmdline) };
    let name = Path::new(first).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| first.to_string());
    name.to_lowercase()
}

/// Bytes for a non-character key (arrows, F-keys, Ctrl+letter, Alt+key).
/// `None`: let the character arrive through WM_CHAR, or not a terminal key.
pub fn key_bytes(vk: u16, ctrl: bool, shift: bool, alt: bool, app_cursor: bool) -> Option<Vec<u8>> {
    let m = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    let csi = |final_: char| -> Vec<u8> {
        if m > 1 {
            format!("\x1b[1;{m}{final_}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{final_}").into_bytes()
        } else {
            format!("\x1b[{final_}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if m > 1 {
            format!("\x1b[{n};{m}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let esc = |mut b: Vec<u8>| -> Vec<u8> {
        if alt {
            b.insert(0, 0x1b);
        }
        b
    };
    Some(match vk {
        0x0D => esc(vec![b'\r']),
        0x08 => esc(vec![if ctrl { 0x08 } else { 0x7f }]),
        0x09 if ctrl => return None,
        0x09 => {
            if shift {
                b"\x1b[Z".to_vec()
            } else {
                vec![b'\t']
            }
        }
        0x1B => vec![0x1b],
        0x26 => csi('A'),
        0x28 => csi('B'),
        0x27 => csi('C'),
        0x25 => csi('D'),
        0x24 => csi('H'),
        0x23 => csi('F'),
        0x2D => tilde(2),
        0x2E => tilde(3),
        0x21 => tilde(5),
        0x22 => tilde(6),
        0x70..=0x73 => {
            let f = (b'P' + (vk - 0x70) as u8) as char;
            if m > 1 {
                format!("\x1b[1;{m}{f}").into_bytes()
            } else {
                format!("\x1bO{f}").into_bytes()
            }
        }
        0x74..=0x7B => tilde([15, 17, 18, 19, 20, 21, 23, 24][(vk - 0x74) as usize]),
        // AltGr (Ctrl+Alt) types characters: leave those to WM_CHAR.
        _ if ctrl && alt => return None,
        0x41..=0x5A if ctrl => vec![(vk - 0x40) as u8],
        0x20 if ctrl => vec![0],
        0xDB if ctrl => vec![0x1b],
        0xDC if ctrl => vec![0x1c],
        0xDD if ctrl => vec![0x1d],
        0xBF if ctrl => vec![0x1f],
        0x41..=0x5A if alt => {
            let c = if shift { vk as u8 } else { vk as u8 + 32 };
            vec![0x1b, c]
        }
        0x30..=0x39 if alt => vec![0x1b, vk as u8],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_encode() {
        assert_eq!(key_bytes(0x26, false, false, false, false).unwrap(), b"\x1b[A");
        assert_eq!(key_bytes(0x26, false, false, false, true).unwrap(), b"\x1bOA");
        assert_eq!(key_bytes(0x25, true, false, false, false).unwrap(), b"\x1b[1;5D");
        assert_eq!(key_bytes(0x43, true, false, false, false).unwrap(), [3]);
        assert_eq!(key_bytes(0x2E, false, false, false, false).unwrap(), b"\x1b[3~");
        assert_eq!(key_bytes(0x74, false, false, false, false).unwrap(), b"\x1b[15~");
        assert_eq!(key_bytes(0x46, false, false, true, false).unwrap(), b"\x1bf");
        assert_eq!(key_bytes(0x08, false, false, false, false).unwrap(), [0x7f]);
        assert!(key_bytes(0x41, false, false, false, false).is_none());
        assert!(key_bytes(0x51, true, false, true, false).is_none());
    }

    #[test]
    fn base64_and_launch() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
        let l = launch("pwsh.exe -NoLogo", true, (1, 2, 3));
        assert!(l.cmdline.starts_with("pwsh.exe -NoLogo -NoExit -EncodedCommand "));
        assert!(l.env.iter().any(|(k, v)| k == "NOTEPAD_ACCENT" && v == "1;2;3"));
        assert_eq!(launch("pwsh.exe -NoLogo", false, (1, 2, 3)).cmdline, "pwsh.exe -NoLogo");
        assert_eq!(launch("pwsh -Command foo", true, (0, 0, 0)).cmdline, "pwsh -Command foo");
        assert!(launch("cmd.exe", true, (0, 0, 0)).env.iter().any(|(k, _)| k == "PROMPT"));
    }

    #[test]
    fn shell_names() {
        assert_eq!(shell_name("pwsh.exe -NoLogo"), "pwsh");
        assert_eq!(shell_name("\"C:\\Program Files\\Git\\bin\\bash.exe\" --login"), "bash");
        assert_eq!(shell_name("cmd.exe"), "cmd");
    }
}
