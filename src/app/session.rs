//! Settings, session (open tabs) and crash-recovery drafts.
//!
//! - settings.ini (%APPDATA%\notepad-rs): human-editable, opened in a tab
//!   with Ctrl+, and re-read when saved.
//! - session.txt (%APPDATA%\notepad-rs): tabs in order, caret, scroll,
//!   window placement.
//! - recovery\*.txt (%LOCALAPPDATA%\notepad-rs): unsaved text of dirty
//!   tabs, so every restart picks up where it left off (Windows 11 Notepad).
//!
//! First run after the GPUI version migrates its JSON files.

use crate::ui::theme::ThemeName;
use std::path::{Path, PathBuf};

pub fn app_dir() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join("notepad-rs")
}

pub fn recovery_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("notepad-rs")
        .join("recovery")
}

pub fn settings_path() -> PathBuf {
    app_dir().join("settings.ini")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub font_size: f32,
    pub theme: ThemeName,
    pub wrap: bool,
    pub show_whitespace: bool,
    pub restore_session: bool,
    /// Keep the open-files rail docked instead of auto-hiding.
    pub rail_pinned: bool,
    /// Hide token-like values behind dots (click in or use the gutter eye).
    pub mask_secrets: bool,
    /// Pin enclosing functions / sections at the top while scrolling.
    pub sticky_scroll: bool,
    /// ACP agents: (name, command line). First is the default.
    pub agents: Vec<(String, String)>,
    /// Shell for the terminal page (empty: PowerShell 7, else Windows PowerShell, else cmd).
    pub terminal_shell: String,
    /// notepad-rs's own prompt in the terminal (off: the shell's / your profile's).
    pub terminal_prompt: bool,
}

fn default_agents() -> Vec<(String, String)> {
    vec![
        ("claude".into(), "npx -y @agentclientprotocol/claude-agent-acp".into()),
        ("opencode".into(), "opencode acp".into()),
    ]
}

impl Default for Settings {
    fn default() -> Self {
        Self { font_size: 13.0, theme: ThemeName::Dark, wrap: true, show_whitespace: false, restore_session: true, rail_pinned: false, mask_secrets: true, sticky_scroll: true, agents: default_agents(), terminal_shell: String::new(), terminal_prompt: true }
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Some(true),
        "false" | "off" | "no" | "0" => Some(false),
        _ => None,
    }
}

impl Settings {
    pub fn load() -> Self {
        match std::fs::read_to_string(settings_path()) {
            Ok(text) => Self::parse(&text),
            // Not written here: a missing file marks the first run (the
            // welcome page), and the app saves it right after.
            Err(_) => Self::migrate_json().unwrap_or_default(),
        }
    }

    pub fn parse(text: &str) -> Self {
        let mut s = Settings::default();
        let mut saw_agent = false;
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "font_size" => {
                    if let Ok(n) = v.parse::<f32>() {
                        s.font_size = n.clamp(8.0, 40.0);
                    }
                }
                "theme" => s.theme = ThemeName::parse(v).unwrap_or(s.theme),
                "mask_secrets" => s.mask_secrets = parse_bool(v).unwrap_or(s.mask_secrets),
                "sticky_scroll" => s.sticky_scroll = parse_bool(v).unwrap_or(s.sticky_scroll),
                "terminal_shell" => s.terminal_shell = v.to_string(),
                "terminal_prompt" => s.terminal_prompt = v != "own",
                k if k.starts_with("agent.") && !v.is_empty() => {
                    // Agents listed in the file replace the defaults, in order.
                    if !saw_agent {
                        s.agents.clear();
                        saw_agent = true;
                    }
                    let name = k["agent.".len()..].trim().to_string();
                    match s.agents.iter_mut().find(|(n, _)| *n == name) {
                        Some(a) => a.1 = v.to_string(),
                        None => s.agents.push((name, v.to_string())),
                    }
                }
                "word_wrap" => s.wrap = parse_bool(v).unwrap_or(s.wrap),
                "show_whitespace" => s.show_whitespace = parse_bool(v).unwrap_or(s.show_whitespace),
                "restore_session" => s.restore_session = parse_bool(v).unwrap_or(s.restore_session),
                "rail" => s.rail_pinned = v == "pinned",
                _ => {}
            }
        }
        s
    }

    pub fn to_text(&self) -> String {
        format!(
            "# Settings. Edit and save (Ctrl+S): changes apply immediately.\n\
             \n\
             # Editor font size in points (8-40). Ctrl+= / Ctrl+- / Ctrl+0 also change it.\n\
             font_size = {}\n\
             \n\
             # dark | light | rose\n\
             theme = {}\n\
             \n\
             # Wrap long lines in new tabs (Alt+Z toggles per tab).\n\
             word_wrap = {}\n\
             \n\
             # Draw dots for spaces and arrows for tabs.\n\
             show_whitespace = {}\n\
             \n\
             # Reopen tabs (including unsaved changes) on the next start.\n\
             restore_session = {}\n\
             \n\
             # Open-files rail: auto (slides in from the left edge) | pinned. Ctrl+B toggles.\n\
             rail = {}\n\
             \n\
             # Hide secrets (API keys, tokens, passwords) behind dots until you click in.\n\
             mask_secrets = {}\n\
             \n\
             # Keep the enclosing function / class / section pinned at the top while scrolling.\n\
             sticky_scroll = {}\n\
             \n\
             # Shell for the terminal (Ctrl+`). Empty: PowerShell 7, else Windows PowerShell, else cmd.\n\
             # e.g. terminal_shell = cmd.exe   or   terminal_shell = \"C:\\Program Files\\Git\\bin\\bash.exe\" --login\n\
             terminal_shell = {}\n\
             \n\
             # Terminal prompt: notepad (a quiet one-line prompt drawn to match the editor) | own (your profile's).\n\
             terminal_prompt = {}\n\
             \n\
             # Coding agents for Ctrl+Shift+A (Agent Client Protocol). agent.<name> = command line;\n\
             # the first is the default. Claude Code runs through Zed's ACP adapter (needs Node.js).\n\
             {}",
            self.font_size,
            self.theme.as_str(),
            self.wrap,
            self.show_whitespace,
            self.restore_session,
            if self.rail_pinned { "pinned" } else { "auto" },
            self.mask_secrets,
            self.sticky_scroll,
            self.terminal_shell,
            if self.terminal_prompt { "notepad" } else { "own" },
            self.agents.iter().map(|(n, c)| format!("agent.{n} = {c}\n")).collect::<String>()
        )
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(app_dir());
        let _ = std::fs::write(settings_path(), self.to_text());
    }

    fn migrate_json() -> Option<Settings> {
        let text = std::fs::read_to_string(app_dir().join("settings.json")).ok()?;
        let json = json::parse(&text)?;
        let mut s = Settings::default();
        if let Some(n) = json.get("font_size").and_then(|v| v.num()) {
            s.font_size = n as f32;
        }
        if let Some(t) = json.get("theme").and_then(|v| v.str()) {
            s.theme = if t == "light" { ThemeName::Light } else { ThemeName::Dark };
        }
        if let Some(b) = json.get("restore_session").and_then(|v| v.boolean()) {
            s.restore_session = b;
        }
        Some(s)
    }
}

/// One tab in the saved session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TabState {
    pub path: Option<PathBuf>,
    pub caret: usize,
    pub scroll_line: usize,
    /// Recovery draft file name (dirty tabs only).
    pub draft: Option<String>,
    pub encoding: String,
    pub eol: String,
    pub lang: String,
    pub wrap: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Session {
    pub active: usize,
    pub tabs: Vec<TabState>,
    /// left, top, right, bottom, show command.
    pub window: Option<[i32; 5]>,
    /// Folder shown in the rail's Folder view.
    pub folder: Option<PathBuf>,
    /// Last caret / scroll of recently closed files (most recent first).
    pub positions: Vec<(PathBuf, usize, usize)>,
}

/// Remembered positions kept in the session.
pub const MAX_POSITIONS: usize = 200;

const HEADER: &str = "notepad-rs session 2";

impl Session {
    pub fn path() -> PathBuf {
        app_dir().join("session.txt")
    }

    pub fn load() -> Session {
        match std::fs::read_to_string(Self::path()) {
            Ok(text) => Self::parse(&text),
            Err(_) => Self::migrate_json().unwrap_or_default(),
        }
    }

    pub fn parse(text: &str) -> Session {
        let mut s = Session::default();
        let mut lines = text.lines();
        if lines.next() != Some(HEADER) {
            return s;
        }
        for line in lines {
            if let Some(v) = line.strip_prefix("active=") {
                s.active = v.parse().unwrap_or(0);
            } else if let Some(v) = line.strip_prefix("window=") {
                let nums: Vec<i32> = v.split(',').filter_map(|n| n.parse().ok()).collect();
                if nums.len() == 5 {
                    s.window = Some([nums[0], nums[1], nums[2], nums[3], nums[4]]);
                }
            } else if let Some(v) = line.strip_prefix("folder=") {
                s.folder = (!v.is_empty()).then(|| PathBuf::from(v));
            } else if let Some(v) = line.strip_prefix("pos\t") {
                let f: Vec<&str> = v.splitn(3, '\t').collect();
                if f.len() == 3 {
                    s.positions.push((PathBuf::from(f[2]), f[0].parse().unwrap_or(0), f[1].parse().unwrap_or(0)));
                }
            } else if let Some(v) = line.strip_prefix("tab\t") {
                let f: Vec<&str> = v.split('\t').collect();
                let get = |i: usize| f.get(i).copied().unwrap_or("");
                s.tabs.push(TabState {
                    path: (!get(0).is_empty()).then(|| PathBuf::from(get(0))),
                    caret: get(1).parse().unwrap_or(0),
                    scroll_line: get(2).parse().unwrap_or(0),
                    draft: (!get(3).is_empty()).then(|| get(3).to_string()),
                    encoding: get(4).to_string(),
                    eol: get(5).to_string(),
                    lang: get(6).to_string(),
                    wrap: parse_bool(get(7)),
                });
            }
        }
        s
    }

    pub fn to_text(&self) -> String {
        let mut out = format!("{HEADER}\nactive={}\n", self.active);
        if let Some(w) = self.window {
            out.push_str(&format!("window={},{},{},{},{}\n", w[0], w[1], w[2], w[3], w[4]));
        }
        if let Some(f) = &self.folder {
            out.push_str(&format!("folder={}\n", f.display()));
        }
        for (path, caret, scroll) in self.positions.iter().take(MAX_POSITIONS) {
            out.push_str(&format!("pos\t{caret}\t{scroll}\t{}\n", path.display()));
        }
        for t in &self.tabs {
            out.push_str(&format!(
                "tab\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                t.path.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
                t.caret,
                t.scroll_line,
                t.draft.clone().unwrap_or_default(),
                t.encoding,
                t.eol,
                t.lang,
                t.wrap.map(|w| w.to_string()).unwrap_or_default(),
            ));
        }
        out
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(app_dir());
        let _ = crate::app::document::write_atomic(&Self::path(), self.to_text().as_bytes());
    }

    /// Import the GPUI version's session.json + recovery.json.
    fn migrate_json() -> Option<Session> {
        let mut s = Session::default();
        if let Some(json) = std::fs::read_to_string(app_dir().join("session.json")).ok().and_then(|t| json::parse(&t)) {
            s.active = json.get("active").and_then(|v| v.num()).unwrap_or(0.0) as usize;
            for f in json.get("files").and_then(|v| v.arr()).unwrap_or(&[]) {
                if let Some(p) = f.get("path").and_then(|v| v.str()) {
                    s.tabs.push(TabState { path: Some(PathBuf::from(p)), ..Default::default() });
                }
            }
        }
        let rdir = recovery_dir();
        if let Some(json) = std::fs::read_to_string(rdir.join("recovery.json")).ok().and_then(|t| json::parse(&t)) {
            for e in json.arr().unwrap_or(&[]) {
                let Some(draft) = e.get("draft").and_then(|v| v.str()) else { continue };
                let path = e.get("path").and_then(|v| v.str()).map(PathBuf::from);
                match s.tabs.iter_mut().find(|t| t.path.is_some() && t.path == path) {
                    Some(t) => t.draft = Some(draft.to_string()),
                    None => s.tabs.push(TabState { path, draft: Some(draft.to_string()), ..Default::default() }),
                }
            }
        }
        (!s.tabs.is_empty()).then_some(s)
    }
}

pub fn read_draft(name: &str) -> Option<String> {
    std::fs::read_to_string(recovery_dir().join(name)).ok()
}

/// Write a recovery draft. While editing it runs off the UI thread (a rope
/// clone is O(1), so a 100 MB dirty buffer never stalls typing); on exit
/// (`sync`) it completes before the process ends.
pub fn write_draft(name: &str, rope: ropey::Rope, sync: bool) {
    let path = recovery_dir().join(name);
    let job = move || {
        let _ = std::fs::create_dir_all(recovery_dir());
        let tmp = path.with_extension("tmp");
        let write = || -> std::io::Result<()> {
            use std::io::Write;
            let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
            for chunk in rope.chunks() {
                f.write_all(chunk.as_bytes())?;
            }
            f.flush()?;
            drop(f);
            std::fs::rename(&tmp, &path)
        };
        let _ = write();
    };
    if sync {
        job();
    } else {
        std::thread::spawn(job);
    }
}

/// Delete draft files not referenced by `keep`.
pub fn prune_drafts(keep: &[String]) {
    let Ok(entries) = std::fs::read_dir(recovery_dir()) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let ours = name.ends_with(".txt") || name == "recovery.json";
        if ours && !keep.contains(&name) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

pub fn is_settings_file(path: &Path) -> bool {
    let a = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let b = std::fs::canonicalize(settings_path()).unwrap_or_else(|_| settings_path());
    a == b
}

/// Minimal JSON reader (only for migrating the old files).
mod json {
    #[derive(Debug, Clone)]
    pub enum Value {
        Null,
        Bool(bool),
        Num(f64),
        Str(String),
        Arr(Vec<Value>),
        Obj(Vec<(String, Value)>),
    }

    impl Value {
        pub fn get(&self, key: &str) -> Option<&Value> {
            match self {
                Value::Obj(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
                _ => None,
            }
        }
        pub fn str(&self) -> Option<&str> {
            if let Value::Str(s) = self { Some(s) } else { None }
        }
        pub fn num(&self) -> Option<f64> {
            if let Value::Num(n) = self { Some(*n) } else { None }
        }
        pub fn boolean(&self) -> Option<bool> {
            if let Value::Bool(b) = self { Some(*b) } else { None }
        }
        pub fn arr(&self) -> Option<&[Value]> {
            if let Value::Arr(a) = self { Some(a) } else { None }
        }
    }

    pub fn parse(text: &str) -> Option<Value> {
        let chars: Vec<char> = text.chars().collect();
        let mut i = 0;
        let v = value(&chars, &mut i)?;
        Some(v)
    }

    fn ws(c: &[char], i: &mut usize) {
        while *i < c.len() && c[*i].is_whitespace() {
            *i += 1;
        }
    }

    fn value(c: &[char], i: &mut usize) -> Option<Value> {
        ws(c, i);
        match *c.get(*i)? {
            '{' => {
                *i += 1;
                let mut items = Vec::new();
                loop {
                    ws(c, i);
                    if *c.get(*i)? == '}' {
                        *i += 1;
                        return Some(Value::Obj(items));
                    }
                    let Value::Str(k) = string(c, i)? else { return None };
                    ws(c, i);
                    if *c.get(*i)? != ':' {
                        return None;
                    }
                    *i += 1;
                    items.push((k, value(c, i)?));
                    ws(c, i);
                    if *c.get(*i)? == ',' {
                        *i += 1;
                    }
                }
            }
            '[' => {
                *i += 1;
                let mut items = Vec::new();
                loop {
                    ws(c, i);
                    if *c.get(*i)? == ']' {
                        *i += 1;
                        return Some(Value::Arr(items));
                    }
                    items.push(value(c, i)?);
                    ws(c, i);
                    if *c.get(*i)? == ',' {
                        *i += 1;
                    }
                }
            }
            '"' => string(c, i),
            't' => {
                *i += 4;
                Some(Value::Bool(true))
            }
            'f' => {
                *i += 5;
                Some(Value::Bool(false))
            }
            'n' => {
                *i += 4;
                Some(Value::Null)
            }
            _ => {
                let start = *i;
                while *i < c.len() && (c[*i].is_ascii_digit() || "+-.eE".contains(c[*i])) {
                    *i += 1;
                }
                c[start..*i].iter().collect::<String>().parse().ok().map(Value::Num)
            }
        }
    }

    fn string(c: &[char], i: &mut usize) -> Option<Value> {
        if *c.get(*i)? != '"' {
            return None;
        }
        *i += 1;
        let mut s = String::new();
        loop {
            let ch = *c.get(*i)?;
            *i += 1;
            match ch {
                '"' => return Some(Value::Str(s)),
                '\\' => {
                    let e = *c.get(*i)?;
                    *i += 1;
                    match e {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        'r' => s.push('\r'),
                        'u' => {
                            let hex: String = c.get(*i..*i + 4)?.iter().collect();
                            *i += 4;
                            s.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?).unwrap_or('?'));
                        }
                        other => s.push(other),
                    }
                }
                other => s.push(other),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip() {
        let s = Settings { font_size: 15.0, theme: ThemeName::Rose, wrap: false, show_whitespace: true, restore_session: false, rail_pinned: true, mask_secrets: false, sticky_scroll: false, agents: vec![("claude".into(), "npx x".into()), ("mine".into(), "my-agent --acp".into())], terminal_shell: "cmd.exe /k".into(), terminal_prompt: false };
        assert_eq!(Settings::parse(&s.to_text()), s);
    }

    #[test]
    fn session_roundtrip() {
        let s = Session {
            active: 1,
            window: Some([1, 2, 300, 400, 3]),
            folder: Some(PathBuf::from("C:\\src\\proj")),
            positions: vec![(PathBuf::from("C:\\a\\b.txt"), 42, 3)],
            tabs: vec![
                TabState { path: Some(PathBuf::from("C:\\a b\\x.rs")), caret: 5, scroll_line: 2, encoding: "utf8".into(), eol: "CRLF".into(), lang: "rust".into(), wrap: Some(false), ..Default::default() },
                TabState { path: None, draft: Some("d.txt".into()), ..Default::default() },
            ],
        };
        assert_eq!(Session::parse(&s.to_text()), s);
    }

    #[test]
    fn old_json_parses() {
        let v = json::parse(r#"{"version":1,"active":4,"files":[{"path":"C:\\x\\a.rs","line":0}],"ok":true,"n":null}"#).unwrap();
        assert_eq!(v.get("active").unwrap().num(), Some(4.0));
        assert_eq!(v.get("files").unwrap().arr().unwrap()[0].get("path").unwrap().str(), Some("C:\\x\\a.rs"));
    }
}
