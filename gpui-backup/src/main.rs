//! notepad-rs — a mini-Notepad++ for Windows in pure Rust + GPUI.
//!
//! Phase 1: real documents. Tabs (in the custom title bar), file
//! open/save/save-as (dialogs, CLI args, drag-drop), encoding + line-ending
//! preservation, dirty tracking, wrap toggle, live status bar. See
//! DESIGN.md for scope and the phase plan.

#![cfg_attr(not(test), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::StyledExt as _;
use gpui_kit::component::input::{
    Editor, EditorState, GutterDecoration, GutterDecorationCollection, Input, InputEvent,
    InputState, Position,
};
use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::*;
use gpui_kit::prelude::FluentBuilder as _;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

gpui_kit::actions!(
    notepad_rs,
    [
        NewTab, OpenFile, SaveFile, SaveAsFile, CloseTab, NextTab, PrevTab, ToggleWrap,
        GotoLine, ZoomIn, ZoomOut, ResetZoom, Quit, OpenSettings, BookmarkToggle,
        BookmarkNext, BookmarkPrev
    ]
);

// ---------------------------------------------------------------------------
// DWM square corners (theme radius 0 alone is not enough on Windows 11)
// ---------------------------------------------------------------------------

#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(hwnd: *mut c_void, attr: u32, value: *const c_void, size: u32)
        -> i32;
}

/// NB: `window.window_handle()` is GPUI's inherent method; call the
/// raw-window-handle trait explicitly to get the platform HWND.
fn hwnd_of(window: &Window) -> Option<isize> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        _ => None,
    }
}

/// DWMWA_WINDOW_CORNER_PREFERENCE (33) = DWMWCP_DONOTROUND (1).
fn force_square_corners(window: &Window) {
    if let Some(hwnd) = hwnd_of(window) {
        let preference: u32 = 1;
        unsafe {
            DwmSetWindowAttribute(
                hwnd as *mut c_void,
                33,
                &preference as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

#[link(name = "user32")]
extern "system" {
    fn ShowWindowAsync(hwnd: isize, cmd: i32) -> i32;
}

/// Show a window created hidden (`WindowOptions.show = false`). GPUI's
/// Windows backend exposes no public show(), so go through Win32 directly
/// (same HWND source as the corner fix).
fn show_window_api(window: &Window) {
    if let Some(hwnd) = hwnd_of(window) {
        unsafe {
            ShowWindowAsync(hwnd, 5); // SW_SHOW
        }
    }
}

/// App assets: the bundled GPUI Kit (Lucide) icons, plus our brand mark
/// embedded from assets/brand for the title bar.
struct AppAssets;

impl AssetSource for AppAssets {
    fn load(
        &self,
        path: &str,
    ) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match path {
            "icons/app.png" => Ok(Some(std::borrow::Cow::Borrowed(
                include_bytes!("../assets/brand/icon-64.png").as_slice(),
            ))),
            _ => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<gpui_kit::SharedString>> {
        match path {
            "icons" => Ok(vec!["icons/app.png".into()]),
            _ => gpui_kit::assets::Assets.list(path),
        }
    }
}

// ---------------------------------------------------------------------------
// Design tokens (Zed-like: compact, minimal, dark, squared)
// ---------------------------------------------------------------------------

/// Color tokens for the chrome. Dark is the default; Light is selectable
/// in Settings. The editor widget's own colors follow the GPUI theme mode.
#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    surface: u32,
    editor_bg: u32,
    border: u32,
    text: u32,
    muted: u32,
    accent: u32,
}

const DARK_PALETTE: Palette = Palette {
    bg: 0x111214,
    surface: 0x16181B,
    editor_bg: 0x1A1C1F,
    border: 0x26282C,
    text: 0xDCDCDC,
    muted: 0x74777E,
    accent: 0x5B8DEF,
};

const LIGHT_PALETTE: Palette = Palette {
    bg: 0xF3F3F3,
    surface: 0xECECEC,
    editor_bg: 0xFFFFFF,
    border: 0xD9D9D9,
    text: 0x1C1C1E,
    muted: 0x6E6E6E,
    accent: 0x2B6CB0,
};

const STATUS_BAR_H: f32 = 24.0;
const TITLE_BAR_H: f32 = 28.0;

// ---------------------------------------------------------------------------
// Encoding + line endings (the layer gpui-component's editor doesn't own)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EncodingKind {
    Utf8,
    Utf8Bom,
    Utf16LeBom,
    Win1252,
}

impl EncodingKind {
    fn label(self) -> &'static str {
        match self {
            EncodingKind::Utf8 => "UTF-8",
            EncodingKind::Utf8Bom => "UTF-8 BOM",
            EncodingKind::Utf16LeBom => "UTF-16LE",
            EncodingKind::Win1252 => "Windows-1252",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Eol {
    Lf,
    Crlf,
    Cr,
}

impl Eol {
    fn seq(self) -> &'static str {
        match self {
            Eol::Lf => "\n",
            Eol::Crlf => "\r\n",
            Eol::Cr => "\r",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Eol::Lf => "LF",
            Eol::Crlf => "CRLF",
            Eol::Cr => "CR",
        }
    }
}

fn detect_eol(text: &str) -> Eol {
    let crlf = text.matches("\r\n").count();
    let bare_lf = text
        .chars()
        .zip(text.chars().skip(1))
        .filter(|(a, b)| *a == '\n' && *b != '\r')
        .count();
    let bare_cr = text.matches('\r').count() - crlf;
    if crlf >= bare_lf && crlf >= bare_cr && crlf > 0 {
        Eol::Crlf
    } else if bare_cr > bare_lf && bare_cr > 0 {
        Eol::Cr
    } else {
        Eol::Lf
    }
}

/// Decode file bytes to editor text (LF-normalized), remembering the
/// original encoding and dominant line ending for a faithful round-trip.
fn decode(bytes: &[u8]) -> (String, EncodingKind, Eol) {
    let (decoded, kind) = if bytes.starts_with(&[0xFF, 0xFE]) {
        (
            encoding_rs::UTF_16LE.decode(&bytes[2..]).0.into_owned(),
            EncodingKind::Utf16LeBom,
        )
    } else if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        (
            encoding_rs::UTF_8.decode(&bytes[3..]).0.into_owned(),
            EncodingKind::Utf8Bom,
        )
    } else {
        match std::str::from_utf8(bytes) {
            Ok(text) => (text.to_owned(), EncodingKind::Utf8),
            Err(_) => (
                encoding_rs::WINDOWS_1252.decode(bytes).0.into_owned(),
                EncodingKind::Win1252,
            ),
        }
    };
    let eol = detect_eol(&decoded);
    let normalized = decoded.replace("\r\n", "\n").replace('\r', "\n");
    (normalized, kind, eol)
}

fn encode(text: &str, kind: EncodingKind, eol: Eol) -> Vec<u8> {
    let converted = text.replace('\n', eol.seq());
    match kind {
        EncodingKind::Utf8 => converted.into_bytes(),
        EncodingKind::Utf8Bom => {
            let mut out = vec![0xEF, 0xBB, 0xBF];
            out.extend_from_slice(converted.as_bytes());
            out
        }
        EncodingKind::Utf16LeBom => {
            // NB: encoding_rs's UTF_16LE *encoder* emits UTF-8 per the
            // WHATWG spec (only its decoder is real UTF-16). Encode manually.
            let mut out = vec![0xFF, 0xFE];
            for unit in converted.encode_utf16() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
            out
        }
        EncodingKind::Win1252 => encoding_rs::WINDOWS_1252.encode(&converted).0.into_owned(),
    }
}

fn language_for(path: Option<&Path>) -> &'static str {
    let ext = path
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .unwrap_or("");
    match ext.to_ascii_lowercase().as_str() {
        "rs" => "rust",
        "md" | "markdown" => "markdown",
        "toml" => "toml",
        "json" => "json",
        "py" => "python",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" | "tsx" => "tsx",
        "ts" => "typescript",
        "html" | "htm" => "html",
        "css" => "css",
        "c" | "h" => "c",
        "cpp" | "cxx" | "cc" | "hpp" | "hh" => "cpp",
        "cs" => "csharp",
        "go" => "go",
        "java" => "java",
        "sh" | "bash" | "zsh" => "bash",
        "yml" | "yaml" => "yaml",
        "sql" => "sql",
        "lua" => "lua",
        "php" => "php",
        "rb" => "ruby",
        _ => "plaintext",
    }
}

fn language_label(language: &str) -> String {
    match language {
        "plaintext" => "Plain Text".to_string(),
        "cpp" => "C++".to_string(),
        "csharp" => "C#".to_string(),
        "tsx" => "TSX".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        }
    }
}

fn line_byte_range(text: &str, line: u32) -> std::ops::Range<usize> {
    let mut starts = vec![0usize];
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(index + 1);
        }
    }
    let start = starts.get(line as usize).copied().unwrap_or(text.len());
    let end = starts
        .get(line as usize + 1)
        .copied()
        .unwrap_or(text.len());
    start..end
}

// ---------------------------------------------------------------------------
// Document
// ---------------------------------------------------------------------------

struct Document {
    id: u64,
    editor: Entity<EditorState>,
    path: Option<PathBuf>,
    encoding: EncodingKind,
    eol: Eol,
    language: &'static str,
    /// Editor text as of last load/save; dirty = current != saved.
    saved: SharedString,
    dirty: bool,
    wrap: bool,
    bookmarks_coll: Option<GutterDecorationCollection>,
    _subscriptions: Vec<Subscription>,
}

impl Document {
    fn title(&self) -> String {
        match &self.path {
            Some(path) => path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned()),
            None => format!("Untitled-{}", self.id),
        }
    }
}

// ---------------------------------------------------------------------------
// Persistence: settings, session, crash-recovery drafts (Phase 2)
// ---------------------------------------------------------------------------

fn app_data_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("notepad-rs")
}

fn local_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("notepad-rs")
}

fn recovery_dir() -> PathBuf {
    local_data_dir().join("recovery")
}

#[derive(Serialize, Deserialize, Clone)]
struct Settings {
    #[serde(default = "default_font_size")]
    font_size: f32,
    #[serde(default = "default_true")]
    restore_session: bool,
    #[serde(default = "default_theme")]
    theme: String,
    #[serde(default)]
    version: u32,
}

fn default_font_size() -> f32 {
    13.0
}
fn default_true() -> bool {
    true
}
fn default_theme() -> String {
    "dark".to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font_size: default_font_size(),
            restore_session: true,
            theme: default_theme(),
            version: 3,
        }
    }
}

impl Settings {
    fn load() -> Self {
        let path = app_data_dir().join("settings.json");
        let mut settings: Self = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        // v3 semantics: Windows 11 Notepad — every restart picks up where
        // it left off (tabs + dirty state intact). Restore is the default;
        // the settings toggle can still turn it off.
        if settings.version < 3 {
            settings.version = 3;
            settings.restore_session = true;
        }
        settings
    }

    fn save(&self) {
        let dir = app_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(dir.join("settings.json"), text);
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SessionFile {
    path: String,
    line: u32,
    character: u32,
}

#[derive(Serialize, Deserialize)]
struct Session {
    version: u32,
    active: usize,
    files: Vec<SessionFile>,
}

#[derive(Serialize, Deserialize, Clone)]
struct RecoveryEntry {
    id: u64,
    path: Option<String>,
    draft: String,
}

/// Write via a temp file in the same directory + rename, so a crash mid-save
/// can never truncate the original file.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp_name = format!(
        ".tmp-{}-{}",
        std::process::id(),
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    );
    let tmp = path.with_file_name(tmp_name);
    std::fs::write(&tmp, bytes)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&tmp);
            Err(error)
        }
    }
}

// ---------------------------------------------------------------------------
// App view
// ---------------------------------------------------------------------------

/// What the custom close prompt is asking about.
#[derive(Clone, Copy)]
enum PromptRequest {
    CloseTab(u64),
    CloseWindow,
}

/// Placeholder shell shown from the instant the window paints until
/// gpui-kit init finishes and the real editor swaps in (fast perceived
/// startup: full init is deferred behind first paint).
struct ShellView {
    inner: Option<Entity<AppView>>,
}

impl Render for ShellView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        match &self.inner {
            Some(view) => div()
                .size_full()
                .child(AnyView::from(view.clone()))
                .into_any_element(),
            None => div()
                .size_full()
                .bg(rgb(0x111214))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(img("icons/app.png").w(px(56.0)).h(px(56.0)))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x74777E))
                        .child("notepad-rs"),
                )
                .into_any_element(),
        }
    }
}

struct AppView {
    docs: Vec<Document>,
    active: usize,
    next_id: u64,
    status_msg: Option<String>,
    title_cache: String,
    settings: Settings,
    palette: Palette,
    state_task: Option<Task<()>>,
    goto_open: bool,
    goto_input: Option<Entity<InputState>>,
    goto_sub: Option<Subscription>,
    goto_pending: bool,
    force_close: bool,
    first_frame_profiled: bool,
    menu_open: bool,
    settings_open: bool,
    /// Dirty docs closed this session: their drafts stay in recovery and
    /// the tabs come back next launch (Windows 11 Notepad behavior).
    closed_dirty: std::collections::HashMap<u64, Option<String>>,
    prompt_state: Option<PromptRequest>,
    discarded_ids: std::collections::HashSet<u64>,
}

impl AppView {
    fn new() -> Self {
        let settings = Settings::load();
        let palette = if settings.theme == "light" {
            LIGHT_PALETTE
        } else {
            DARK_PALETTE
        };
        Self {
            docs: Vec::new(),
            active: 0,
            next_id: 1,
            status_msg: None,
            title_cache: String::new(),
            settings,
            palette,
            state_task: None,
            goto_open: false,
            goto_input: None,
            goto_sub: None,
            goto_pending: false,
            force_close: false,
            first_frame_profiled: false,
            menu_open: false,
            settings_open: false,
            closed_dirty: std::collections::HashMap::new(),
            prompt_state: None,
            discarded_ids: std::collections::HashSet::new(),
        }
    }

    fn active_doc(&self) -> Option<&Document> {
        self.docs.get(self.active)
    }

    fn active_doc_mut(&mut self) -> Option<&mut Document> {
        self.docs.get_mut(self.active)
    }

    fn focus_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc() {
            let editor = doc.editor.clone();
            editor.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    fn add_document(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        path: Option<PathBuf>,
        text: String,
        encoding: EncodingKind,
        eol: Eol,
    ) {
        let id = self.next_id;
        self.next_id += 1;
        let language = language_for(path.as_deref());
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .default_value(text.clone())
                .language(language)
        });
        let subscription = cx.subscribe(&editor, move |view, _, ev, cx| {
            if matches!(ev, InputEvent::Change) {
                view.on_editor_change(id, cx);
            }
        });
        self.docs.push(Document {
            id,
            editor,
            path,
            encoding,
            eol,
            language,
            saved: SharedString::from(text.as_str()),
            dirty: false,
            wrap: true,
            bookmarks_coll: None,
            _subscriptions: vec![subscription],
        });
        self.active = self.docs.len() - 1;
        self.focus_active(window, cx);
        self.schedule_state_save(cx);
        cx.notify();
    }

    fn on_editor_change(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(doc) = self.docs.iter_mut().find(|d| d.id == id) {
            let current = doc.editor.read(cx).value();
            doc.dirty = current != doc.saved;
        }
        self.status_msg = None;
        self.schedule_state_save(cx);
        cx.notify();
    }

    fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_document(
            window,
            cx,
            None,
            String::new(),
            EncodingKind::Utf8,
            Eol::Lf,
        );
    }

    fn open_path(&mut self, window: &mut Window, cx: &mut Context<Self>, path: PathBuf) {
        self.open_path_with_cursor(window, cx, path, None);
    }

    fn open_path_with_cursor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        path: PathBuf,
        cursor: Option<(u32, u32)>,
    ) {
        // Already open? Just activate it.
        let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if let Some(index) = self.docs.iter().position(|doc| {
            doc.path
                .as_ref()
                .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()) == canonical)
                .unwrap_or(false)
        }) {
            self.active = index;
            self.focus_active(window, cx);
            cx.notify();
            return;
        }
        match std::fs::read(&path) {
            Ok(bytes) => {
                let (text, encoding, eol) = decode(&bytes);
                self.add_document(window, cx, Some(path), text, encoding, eol);
                if let Some((line, character)) = cursor {
                    if let Some(doc) = self.active_doc() {
                        let editor = doc.editor.clone();
                        editor.update(cx, |state, cx| {
                            state.set_cursor_position(
                                Position {
                                    line,
                                    character,
                                },
                                window,
                                cx,
                            );
                        });
                    }
                }
            }
            Err(error) => {
                self.status_msg = Some(format!("Can't open {}: {error}", path.display()));
                cx.notify();
            }
        }
    }

    fn open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                view.update_in(cx, |this, window, cx| {
                    for path in paths {
                        this.open_path(window, cx, path);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn save_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc_id) = self.active_doc().map(|doc| doc.id) else {
            return;
        };
        let needs_path = self
            .active_doc()
            .map(|doc| doc.path.is_none())
            .unwrap_or(true);
        if needs_path {
            let directory = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let suggested = self
                .active_doc()
                .map(|doc| format!("{}.txt", doc.title()))
                .unwrap_or_else(|| "untitled.txt".to_string());
            let new_path = cx.prompt_for_new_path(&directory, Some(&suggested));
            cx.spawn_in(window, async move |view, cx| {
                if let Ok(Ok(Some(path))) = new_path.await {
                    view.update_in(cx, |this, window, cx| {
                        this.save_doc(window, cx, doc_id, path);
                    })
                    .ok();
                }
            })
            .detach();
        } else if let Some(path) = self.active_doc().and_then(|doc| doc.path.clone()) {
            self.save_doc(window, cx, doc_id, path);
        }
    }

    fn save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc() else { return };
        let doc_id = doc.id;
        let directory = doc
            .path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let suggested = doc.title();
        let new_path = cx.prompt_for_new_path(&directory, Some(&suggested));
        cx.spawn_in(window, async move |view, cx| {
            if let Ok(Ok(Some(path))) = new_path.await {
                view.update_in(cx, |this, window, cx| {
                    this.save_doc(window, cx, doc_id, path);
                })
                .ok();
            }
        })
        .detach();
    }

    fn save_doc(&mut self, window: &mut Window, cx: &mut Context<Self>, id: u64, path: PathBuf) {
        let Some(index) = self.docs.iter().position(|doc| doc.id == id) else {
            return;
        };
        let (bytes, text, language) = {
            let doc = &self.docs[index];
            let text = doc.editor.read(cx).value();
            (
                encode(&text, doc.encoding, doc.eol),
                text,
                language_for(Some(&path)),
            )
        };
        match write_atomic(&path, &bytes) {
            Ok(()) => {
                let doc = &mut self.docs[index];
                doc.path = Some(path.clone());
                doc.saved = text;
                doc.dirty = false;
                if doc.language != language {
                    doc.language = language;
                    let editor = doc.editor.clone();
                    editor.update(cx, |state, cx| state.set_highlighter(language, cx));
                }
                self.status_msg = Some(format!("Saved {}", path.display()));
            }
            Err(error) => {
                self.status_msg = Some(format!("Can't save {}: {error}", path.display()));
            }
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    fn close_doc(&mut self, window: &mut Window, cx: &mut Context<Self>, index: usize) {
        if index >= self.docs.len() {
            return;
        }
        // A dirty doc being closed keeps its draft (write it now, before
        // the editor entity goes away) so the tab returns next launch.
        if self.docs[index].dirty
            && self.settings.restore_session
            && !self.discarded_ids.contains(&self.docs[index].id)
        {
            let doc = &self.docs[index];
            let draft = format!("doc-{}.txt", doc.id);
            let text = doc.editor.read(cx).value();
            let rdir = recovery_dir();
            let _ = std::fs::create_dir_all(&rdir);
            if std::fs::write(rdir.join(&draft), text.as_ref()).is_ok() {
                let path = doc.path.as_ref().map(|p| p.to_string_lossy().into_owned());
                self.closed_dirty.insert(doc.id, path);
            }
        }
        self.docs.remove(index);
        if self.docs.is_empty() {
            self.new_tab(window, cx);
            return;
        }
        if self.active >= self.docs.len() {
            self.active = self.docs.len() - 1;
        } else if index < self.active {
            self.active -= 1;
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>, index: usize) {
        if index < self.docs.len() {
            self.active = index;
            self.focus_active(window, cx);
            self.schedule_state_save(cx);
            cx.notify();
        }
    }

    fn cycle_tab(&mut self, window: &mut Window, cx: &mut Context<Self>, forward: bool) {
        if self.docs.is_empty() {
            return;
        }
        let len = self.docs.len();
        self.active = if forward {
            (self.active + 1) % len
        } else {
            (self.active + len - 1) % len
        };
        self.focus_active(window, cx);
        self.schedule_state_save(cx);
        cx.notify();
    }

    fn toggle_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            doc.wrap = !doc.wrap;
            let wrap = doc.wrap;
            let editor = doc.editor.clone();
            editor.update(cx, |state, cx| state.set_soft_wrap(wrap, window, cx));
        }
        cx.notify();
    }

    fn set_theme(&mut self, light: bool, cx: &mut Context<Self>) {
        Theme::change(
            if light {
                ThemeMode::Light
            } else {
                ThemeMode::Dark
            },
            None,
            cx,
        );
        let size = self.settings.font_size;
        Theme::update(cx, |theme| {
            theme.mono_font_size = px(size);
        });
        self.palette = if light {
            LIGHT_PALETTE
        } else {
            DARK_PALETTE
        };
        self.settings.theme = if light {
            "light".to_string()
        } else {
            "dark".to_string()
        };
        self.settings.save();
        cx.notify();
    }

    fn fold_all(&mut self, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc() {
            let editor = doc.editor.clone();
            editor.update(cx, |state, cx| state.fold_all(cx));
        }
        cx.notify();
    }

    fn unfold_all(&mut self, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc() {
            let editor = doc.editor.clone();
            editor.update(cx, |state, cx| state.unfold_all(cx));
        }
        cx.notify();
    }

    /// Bookmark lines for a document, derived from its tracked gutter
    /// decoration ranges (so they follow edits).
    fn bookmark_lines(&self, doc: &Document, cx: &App) -> Vec<u32> {
        let Some(coll) = &doc.bookmarks_coll else {
            return Vec::new();
        };
        let ranges = coll.get_ranges(cx);
        if ranges.is_empty() {
            return Vec::new();
        }
        let text = doc.editor.read(cx).value();
        let mut starts = vec![0usize];
        for (index, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                starts.push(index + 1);
            }
        }
        let mut lines: Vec<u32> = ranges
            .iter()
            .map(|range| starts.partition_point(|s| *s <= range.start).saturating_sub(1) as u32)
            .collect();
        lines.sort_unstable();
        lines.dedup();
        lines
    }

    fn toggle_bookmark(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc() else { return };
        let id = doc.id;
        let current = doc.editor.read(cx).cursor_position().line;
        let mut lines = self.bookmark_lines(doc, cx);
        let added = if lines.contains(&current) {
            lines.retain(|line| *line != current);
            false
        } else {
            lines.push(current);
            lines.sort_unstable();
            true
        };
        let doc = self.docs.iter_mut().find(|doc| doc.id == id).unwrap();
        if doc.bookmarks_coll.is_none() {
            let editor = doc.editor.clone();
            let coll = editor.update(cx, |state, cx| {
                state.set_gutter_decorations_width(px(6.0), cx);
                state.create_gutter_decorations_collection(vec![], cx)
            });
            doc.bookmarks_coll = Some(coll);
        }
        let text = doc.editor.read(cx).value().to_string();
        let decorations: Vec<GutterDecoration> = lines
            .iter()
            .map(|line| {
                GutterDecoration::new(line_byte_range(&text, *line))
                    .with_color(rgb(self.palette.accent).into())
            })
            .collect();
        if let Some(coll) = &doc.bookmarks_coll {
            coll.set(decorations, cx);
        }
        self.status_msg = Some(format!(
            "Bookmark {} on line {}",
            if added { "added" } else { "removed" },
            current + 1
        ));
        cx.notify();
    }

    fn bookmark_jump(&mut self, window: &mut Window, cx: &mut Context<Self>, forward: bool) {
        let Some(doc) = self.active_doc() else { return };
        let current = doc.editor.read(cx).cursor_position().line;
        let lines = self.bookmark_lines(doc, cx);
        if lines.is_empty() {
            self.status_msg = Some("No bookmarks".to_string());
            cx.notify();
            return;
        }
        let target = if forward {
            lines
                .iter()
                .find(|line| **line > current)
                .copied()
                .unwrap_or(lines[0])
        } else {
            lines
                .iter()
                .rev()
                .find(|line| **line < current)
                .copied()
                .unwrap_or(*lines.last().unwrap())
        };
        let editor = doc.editor.clone();
        editor.update(cx, |state, cx| {
            state.set_cursor_position(
                Position {
                    line: target,
                    character: 0,
                },
                window,
                cx,
            );
        });
        cx.notify();
    }
    /// Close a tab. Dirty docs get the custom prompt (Save / Don't Save /
    /// Cancel); "Don't Save" discards the draft permanently.
    fn close_doc_request(&mut self, window: &mut Window, cx: &mut Context<Self>, index: usize) {
        let Some(doc) = self.docs.get(index) else { return };
        if doc.dirty {
            self.prompt_state = Some(PromptRequest::CloseTab(doc.id));
            cx.notify();
            return;
        }
        self.close_doc(window, cx, index);
        self.persist_state(cx);
        cx.notify();
    }

    /// Window-close gate: clean or forced closes persist and proceed;
    /// dirty closes raise the custom prompt and block for now.
    fn handle_should_close(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.force_close || self.prompt_state.is_some() {
            self.persist_state(cx);
            return true;
        }
        if self.docs.iter().any(|doc| doc.dirty) {
            self.prompt_state = Some(PromptRequest::CloseWindow);
            cx.notify();
            return false;
        }
        self.persist_state(cx);
        true
    }

    fn prompt_cancel(&mut self, cx: &mut Context<Self>) {
        self.prompt_state = None;
        cx.notify();
    }

    fn prompt_dont_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.prompt_state.take() {
            Some(PromptRequest::CloseTab(id)) => {
                self.discarded_ids.insert(id);
                if let Some(index) = self.docs.iter().position(|doc| doc.id == id) {
                    self.close_doc(window, cx, index);
                }
                self.persist_state(cx);
            }
            Some(PromptRequest::CloseWindow) => {
                for doc in &self.docs {
                    if doc.dirty {
                        self.discarded_ids.insert(doc.id);
                    }
                }
                self.force_close = true;
                self.persist_state(cx);
                window.remove_window();
            }
            None => {}
        }
        cx.notify();
    }

    fn prompt_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.prompt_state.take() {
            Some(PromptRequest::CloseTab(id)) => {
                let path = self
                    .docs
                    .iter()
                    .find(|doc| doc.id == id)
                    .and_then(|doc| doc.path.clone());
                let title = self
                    .docs
                    .iter()
                    .find(|doc| doc.id == id)
                    .map(|doc| doc.title())
                    .unwrap_or_else(|| "untitled".to_string());
                match path {
                    Some(path) => {
                        self.save_doc(window, cx, id, path);
                        if let Some(index) =
                            self.docs.iter().position(|doc| doc.id == id)
                        {
                            self.close_doc(window, cx, index);
                        }
                        self.persist_state(cx);
                    }
                    None => {
                        let dir = std::env::current_dir()
                            .unwrap_or_else(|_| PathBuf::from("."));
                        let suggested = format!("{title}.txt");
                        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
                        cx.spawn_in(window, async move |view, cx| {
                            if let Ok(Ok(Some(path))) = rx.await {
                                view.update_in(cx, |this, window, cx| {
                                    this.save_doc(window, cx, id, path);
                                    if let Some(index) =
                                        this.docs.iter().position(|d| d.id == id)
                                    {
                                        this.close_doc(window, cx, index);
                                    }
                                    this.persist_state(cx);
                                })
                                .ok();
                            }
                        })
                        .detach();
                    }
                }
            }
            Some(PromptRequest::CloseWindow) => {
                // Save file-backed docs now; untitled ones via dialog chain.
                let dirty: Vec<(u64, Option<PathBuf>, String)> = self
                    .docs
                    .iter()
                    .filter(|doc| doc.dirty)
                    .map(|doc| (doc.id, doc.path.clone(), doc.title()))
                    .collect();
                let mut untitled = Vec::new();
                for (id, path, _title) in &dirty {
                    match path {
                        Some(path) => self.save_doc(window, cx, *id, path.clone()),
                        None => untitled.push((*id, _title.clone())),
                    }
                }
                if untitled.is_empty() {
                    self.force_close = true;
                    self.persist_state(cx);
                    window.remove_window();
                    return;
                }
                cx.spawn_in(window, async move |view, cx| {
                    for (id, title) in untitled {
                        let dir = std::env::current_dir()
                            .unwrap_or_else(|_| PathBuf::from("."));
                        let suggested = format!("{title}.txt");
                        let rx = view.update_in(cx, |_, _window, cx| {
                            cx.prompt_for_new_path(&dir, Some(&suggested))
                        });
                        let Ok(rx) = rx else { return };
                        match rx.await {
                            Ok(Ok(Some(path))) => {
                                view.update_in(cx, |this, window, cx| {
                                    this.save_doc(window, cx, id, path);
                                })
                                .ok();
                            }
                            _ => return, // cancelled: abort the close
                        }
                    }
                    view.update_in(cx, |this, window, cx| {
                        this.force_close = true;
                        this.persist_state(cx);
                        window.remove_window();
                    })
                    .ok();
                })
                .detach();
            }
            None => {}
        }
        cx.notify();
    }

    fn open_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.goto_open {
            self.goto_open = false;
            self.focus_active(window, cx);
            cx.notify();
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx));
        let sub = cx.subscribe(&input, |this, _, ev, cx| match ev {
            InputEvent::PressEnter { .. } => {
                this.goto_pending = true;
                cx.notify();
            }
            InputEvent::Blur => {
                if this.goto_open {
                    this.goto_open = false;
                    cx.notify();
                }
            }
            _ => {}
        });
        self.goto_input = Some(input.clone());
        self.goto_sub = Some(sub);
        self.goto_open = true;
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// Runs at the top of render (the subscribe callback has no `Window`).
    fn goto_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.goto_pending = false;
        self.goto_open = false;
        let target = self
            .goto_input
            .as_ref()
            .map(|input| input.read(cx).value())
            .unwrap_or_default();
        if let Ok(line) = target.trim().parse::<u32>() {
            if line >= 1 {
                if let Some(doc) = self.active_doc() {
                    let editor = doc.editor.clone();
                    editor.update(cx, |state, cx| {
                        state.set_cursor_position(
                            Position {
                                line: line - 1,
                                character: 0,
                            },
                            window,
                            cx,
                        );
                    });
                }
            }
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    fn zoom_by(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.settings.font_size = (self.settings.font_size + delta).clamp(9.0, 28.0);
        let size = self.settings.font_size;
        Theme::update(cx, |theme| {
            theme.mono_font_size = px(size);
        });
        self.settings.save();
        cx.notify();
    }

    fn zoom_reset(&mut self, cx: &mut Context<Self>) {
        self.settings.font_size = default_font_size();
        Theme::update(cx, |theme| {
            theme.mono_font_size = px(default_font_size());
        });
        self.settings.save();
        cx.notify();
    }

    /// Write session.json (open file paths + cursors + active tab) and
    /// rebuild recovery drafts for every dirty document. Synchronous;
    /// called debounced while editing and once more on quit.
    fn persist_state(&self, cx: &App) {
        let dir = app_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let files: Vec<SessionFile> = self
            .docs
            .iter()
            .filter_map(|doc| {
                let path = doc.path.as_ref()?;
                let pos = doc.editor.read(cx).cursor_position();
                Some(SessionFile {
                    path: path.to_string_lossy().into_owned(),
                    line: pos.line,
                    character: pos.character,
                })
            })
            .collect();
        let session = Session {
            version: 1,
            active: self.active,
            files,
        };
        if let Ok(text) = serde_json::to_string_pretty(&session) {
            let _ = std::fs::write(dir.join("session.json"), text);
        }

        let rdir = recovery_dir();
        let _ = std::fs::create_dir_all(&rdir);
        let mut entries: Vec<RecoveryEntry> = Vec::new();
        for doc in &self.docs {
            if doc.dirty
                && self.settings.restore_session
                && !self.discarded_ids.contains(&doc.id)
            {
                let draft = format!("doc-{}.txt", doc.id);
                let text = doc.editor.read(cx).value();
                if std::fs::write(rdir.join(&draft), text.as_ref()).is_ok() {
                    entries.push(RecoveryEntry {
                        id: doc.id,
                        path: doc.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
                        draft,
                    });
                }
            }
        }
        // Dirty docs closed this session stay in recovery (their tabs come
        // back next launch, dirty state intact — Windows 11 Notepad style).
        if self.settings.restore_session {
            for (id, path) in &self.closed_dirty {
                let draft = format!("doc-{id}.txt");
                if rdir.join(&draft).exists()
                    && !self.discarded_ids.contains(id)
                    && !entries.iter().any(|entry| entry.id == *id)
                {
                    entries.push(RecoveryEntry {
                        id: *id,
                        path: path.clone(),
                        draft,
                    });
                }
            }
        }
        // Remove draft files that are no longer dirty/alive.
        let old: Vec<RecoveryEntry> = std::fs::read_to_string(rdir.join("recovery.json"))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        for entry in &old {
            if !entries.iter().any(|e| e.draft == entry.draft) {
                let _ = std::fs::remove_file(rdir.join(&entry.draft));
            }
        }
        if let Ok(text) = serde_json::to_string_pretty(&entries) {
            let _ = std::fs::write(rdir.join("recovery.json"), text);
        }
    }

    /// Debounce persist_state: dropping the stored Task cancels the
    /// previous timer, so rapid keystrokes coalesce into one write.
    fn schedule_state_save(&mut self, cx: &mut Context<Self>) {
        self.state_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(600)).await;
            this.update(cx, |this, cx| {
                this.persist_state(cx);
                this.state_task = None;
            })
            .ok();
        }));
    }

    /// Startup: restore the previous session first, then open any CLI
    /// files on top as additional tabs (deduped if already restored), then
    /// re-apply recovery drafts (draft text replaces editor content, saved
    /// snapshot stays the on-disk text, so the tab shows dirty). Opening a
    /// file after quitting therefore ADDS a tab instead of replacing the
    /// session — like Windows Notepad.
    fn restore_startup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        cli_files: &[PathBuf],
    ) {
        let mut session_active: Option<usize> = None;
        if self.settings.restore_session {
            let session_path = app_data_dir().join("session.json");
            if let Ok(text) = std::fs::read_to_string(&session_path) {
                if let Ok(session) = serde_json::from_str::<Session>(&text) {
                    session_active = Some(session.active);
                    for file in &session.files {
                        self.open_path_with_cursor(
                            window,
                            cx,
                            PathBuf::from(&file.path),
                            Some((file.line, file.character)),
                        );
                    }
                }
            }
        }

        // CLI files join the restored session as extra tabs (open_path
        // dedupes files that were just restored).
        for path in cli_files {
            self.open_path(window, cx, path.clone());
        }

        // Recovery drafts (only when session restore is enabled).
        if self.settings.restore_session {
        let manifest: Vec<RecoveryEntry> = std::fs::read_to_string(
            recovery_dir().join("recovery.json"),
        )
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
        for entry in manifest {
            let Ok(draft_text) =
                std::fs::read_to_string(recovery_dir().join(&entry.draft))
            else {
                continue;
            };
            let entry_path = entry.path.as_ref().map(PathBuf::from);
            let existing = entry_path.as_ref().and_then(|want| {
                let want_canon =
                    std::fs::canonicalize(want).unwrap_or_else(|_| want.clone());
                self.docs.iter().position(|doc| {
                    doc.path
                        .as_ref()
                        .map(|p| {
                            std::fs::canonicalize(p).unwrap_or_else(|_| p.clone())
                                == want_canon
                        })
                        .unwrap_or(false)
                })
            });
            match existing {
                Some(index) => {
                    let doc = &mut self.docs[index];
                    let draft_owned = draft_text.clone();
                    doc.editor.update(cx, |state, cx| {
                        state.set_value(draft_owned, window, cx);
                    });
                    doc.dirty = draft_text != doc.saved.as_ref();
                }
                None => {
                    self.add_document(
                        window,
                        cx,
                        entry_path,
                        draft_text.clone(),
                        EncodingKind::Utf8,
                        Eol::Lf,
                    );
                    if let Some(doc) = self.docs.last_mut() {
                        doc.saved = SharedString::from("");
                        doc.dirty = !draft_text.is_empty();
                    }
                }
            }
        }
        } // end recovery gate (restore_session)

        // CLI files (if any) already activated their tab above; only
        // restore the remembered active tab for a bare launch.
        if cli_files.is_empty() {
            if let Some(active) = session_active {
                if !self.docs.is_empty() {
                    self.active = active.min(self.docs.len() - 1);
                }
            }
        }
        if self.docs.is_empty() {
            self.new_tab(window, cx);
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    // -- Rendering ----------------------------------------------------------

    fn tab_view(
        &self,
        entity: &Entity<Self>,
        pal: &Palette,
        index: usize,
        doc: &Document,
    ) -> AnyElement {
        let is_active = index == self.active;
        div()
            .id(("tab", doc.id))
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .max_w(px(200.0))
            .pl_3()
            .pr_1()
            .bg(if is_active {
                rgb(pal.editor_bg)
            } else {
                rgb(pal.bg)
            })
            .border_l_1()
            .border_r_1()
            .border_color(rgb(pal.border))
            .text_sm()
            .text_color(if is_active { rgb(pal.text) } else { rgb(pal.muted) })
            .hover(|style| style.bg(rgb(pal.surface)))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx_listener(entity, move |this, _, window, cx| {
                this.activate(window, cx, index);
            }))
            .on_mouse_down(MouseButton::Middle, {
                let entity = entity.clone();
                move |_, window, cx| {
                    entity.update(cx, |this, cx| this.close_doc_request(window, cx, index));
                }
            })
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(doc.title()),
            )
            .child(
                div()
                    .id(("close-tab", doc.id))
                    .flex_none()
                    .ml_2()
                    .px_1()
                    .text_xs()
                    .text_color(if doc.dirty {
                        rgb(pal.accent)
                    } else {
                        rgb(pal.muted)
                    })
                    .hover(|style| style.text_color(rgb(pal.text)))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click({
                        let entity = entity.clone();
                        move |_, window, cx| {
                            cx.stop_propagation();
                            entity.update(cx, |this, cx| this.close_doc_request(window, cx, index));
                        }
                    })
                    .child(if doc.dirty { "●" } else { "✕" }),
            )
            .into_any_element()
    }

    /// One mac-style traffic light, but square and glyph-free: a small
    /// filled square at the right edge. Platform hit-testing performs the
    /// actual minimize/maximize/close via `window_control_area`.
    fn traffic_button(
        &self,
        id: &'static str,
        area: WindowControlArea,
        bg: u32,
        hover_bg: u32,
    ) -> AnyElement {
        div()
            .id(id)
            .w(px(16.0))
            .h(px(16.0))
            .flex_none()
            .bg(rgb(bg))
            .window_control_area(area)
            .hover(move |style| style.bg(rgb(hover_bg)))
            .into_any_element()
    }

    fn title_bar(
        &self,
        entity: &Entity<Self>,
        _window: &mut Window,
        pal: &Palette,
    ) -> impl IntoElement {
        // Our own title row. Windows dragging/double-click-maximize cannot
        // use start_window_move (a no-op in GPUI's Windows backend) or
        // zoom_window (SW_MAXIMIZE only, never restores). Instead, the
        // empty spacer carries the Drag control area: hit-testing maps it
        // to HTCAPTION, so the system drag loop and the native
        // WM_NCLBUTTONDBLCLK maximize toggle handle both gestures. Tabs and
        // buttons must NOT sit under a Drag area (paint-order hit-testing
        // would let it win and swallow their clicks).
        div()
            .id("titlebar")
            .h(px(TITLE_BAR_H))
            .flex_none()
            .flex()
            .items_stretch()
            .bg(rgb(pal.bg))
            .border_b_1()
            .border_color(rgb(pal.border))
            .child(
                div()
                    .id("app-icon")
                    .h_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .px_2()
                    .hover(|style| style.bg(rgb(pal.surface)))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx_listener(entity, |this, _, _window, cx| {
                        this.menu_open = !this.menu_open;
                        cx.notify();
                    }))
                    .child(img("icons/app.png").w(px(18.0)).h(px(18.0))),
            )
            .child(
                div()
                    .h_full()
                    .flex()
                    .min_w_0()
                    .overflow_hidden()
                    .children(
                        self.docs
                            .iter()
                            .enumerate()
                            .map(|(index, doc)| self.tab_view(entity, pal, index, doc))
                            .collect::<Vec<_>>(),
                    ),
            )
            .child(
                div()
                    .id("new-tab")
                    .h_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .px_2()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .hover(|style| style.text_color(rgb(pal.text)).bg(rgb(pal.surface)))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx_listener(entity, |this, _, window, cx| {
                        this.new_tab(window, cx);
                    }))
                    .child("+"),
            )
            .child(
                div()
                    .id("titlebar-drag")
                    .h_full()
                    .flex_1()
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(
                div()
                    .h_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .child(self.traffic_button(
                        "win-min",
                        WindowControlArea::Min,
                        0xC79A2B,
                        0xFEBC2E,
                    ))
                    .child(self.traffic_button(
                        "win-max",
                        WindowControlArea::Max,
                        0x3E8E4C,
                        0x28C840,
                    ))
                    .child(self.traffic_button(
                        "win-close",
                        WindowControlArea::Close,
                        0xC93B37,
                        0xFF5F57,
                    )),
            )
    }

    fn menu_item<F>(
        &self,
        entity: &Entity<Self>,
        pal: &Palette,
        id: &'static str,
        label: &'static str,
        hint: String,
        f: F,
    ) -> AnyElement
    where
        F: Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    {
        let entity = entity.clone();
        div()
            .id(id)
            .flex()
            .justify_between()
            .items_center()
            .gap_4()
            .px_3()
            .py_1()
            .text_sm()
            .text_color(rgb(pal.text))
            .hover(|style| style.bg(rgb(pal.editor_bg)))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(move |_, window, cx| {
                entity.update(cx, |this, cx| {
                    this.menu_open = false;
                    f(this, window, cx);
                });
            })
            .child(label)
            .child(div().text_xs().text_color(rgb(pal.muted)).child(hint))
            .into_any_element()
    }

    fn menu_sep(&self, pal: &Palette) -> AnyElement {
        div()
            .h(px(1.0))
            .my_1()
            .mx_2()
            .bg(rgb(pal.border))
            .into_any_element()
    }

    /// Dropdown opened by clicking the app icon in the title bar.
    fn app_menu(&self, entity: &Entity<Self>, pal: &Palette) -> AnyElement {
        let wrap_hint = match self.active_doc() {
            Some(doc) if doc.wrap => "On".to_string(),
            _ => "Off".to_string(),
        };
        let theme_label: &'static str = if self.settings.theme == "light" {
            "Switch to Dark Theme"
        } else {
            "Switch to Light Theme"
        };
        div()
            .id("app-menu")
            .absolute()
            .top(px(TITLE_BAR_H))
            .left(px(4.0))
            .w(px(232.0))
            .flex()
            .flex_col()
            .py_1()
            .bg(rgb(pal.surface))
            .border_1()
            .border_color(rgb(pal.border))
            .child(self.menu_item(entity, pal, "m-settings", "Settings…", "Ctrl+,".into(), |this, _window, cx| {
                this.settings_open = true;
                cx.notify();
            }))
            .child(self.menu_sep(pal))
            .child(self.menu_item(entity, pal, "m-wrap", "Word Wrap", wrap_hint, |this, window, cx| {
                this.toggle_wrap(window, cx);
            }))
            .child(self.menu_item(entity, pal, "m-fold-all", "Fold All", "".into(), |this, _window, cx| {
                this.fold_all(cx);
            }))
            .child(self.menu_item(entity, pal, "m-unfold-all", "Unfold All", "".into(), |this, _window, cx| {
                this.unfold_all(cx);
            }))
            .child(self.menu_item(entity, pal, "m-bookmark", "Toggle Bookmark", "Ctrl+F2".into(), |this, window, cx| {
                this.toggle_bookmark(window, cx);
            }))
            .child(self.menu_item(entity, pal, "m-bookmark-next", "Next Bookmark", "F2".into(), |this, window, cx| {
                this.bookmark_jump(window, cx, true);
            }))
            .child(self.menu_item(entity, pal, "m-zoom-in", "Zoom In", "Ctrl+=".into(), |this, _window, cx| {
                this.zoom_by(1.0, cx);
            }))
            .child(self.menu_item(entity, pal, "m-zoom-out", "Zoom Out", "Ctrl+-".into(), |this, _window, cx| {
                this.zoom_by(-1.0, cx);
            }))
            .child(self.menu_item(entity, pal, "m-zoom-reset", "Actual Size", "Ctrl+0".into(), |this, _window, cx| {
                this.zoom_reset(cx);
            }))
            .child(self.menu_item(entity, pal, "m-theme", theme_label, "".into(), |this, _window, cx| {
                let light = this.settings.theme != "light";
                this.set_theme(light, cx);
            }))
            .child(self.menu_sep(pal))
            .child(self.menu_item(entity, pal, "m-quit", "Quit", "Ctrl+Q".into(), |_this, window, _cx| {
                window.remove_window();
            }))
            .into_any_element()
    }

    fn settings_button<F>(&self, entity: &Entity<Self>, pal: &Palette, id: &'static str, label: &'static str, f: F) -> AnyElement
    where
        F: Fn(&mut Self, &mut Context<Self>) + 'static,
    {
        let entity = entity.clone();
        div()
            .id(id)
            .w(px(26.0))
            .h(px(26.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(rgb(pal.border))
            .bg(rgb(pal.bg))
            .text_sm()
            .text_color(rgb(pal.text))
            .hover(|style| style.bg(rgb(pal.editor_bg)))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(move |_, _window, cx| {
                entity.update(cx, |this, cx| f(this, cx));
            })
            .child(label)
            .into_any_element()
    }

    fn theme_button(
        &self,
        entity: &Entity<Self>,
        pal: &Palette,
        id: &'static str,
        label: &'static str,
        active: bool,
        light: bool,
    ) -> AnyElement {
        let entity = entity.clone();
        div()
            .id(id)
            .w(px(56.0))
            .h(px(26.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(if active {
                rgb(pal.accent)
            } else {
                rgb(pal.border)
            })
            .bg(if active {
                rgb(pal.editor_bg)
            } else {
                rgb(pal.bg)
            })
            .text_xs()
            .text_color(if active {
                rgb(pal.text)
            } else {
                rgb(pal.muted)
            })
            .hover(|style| style.bg(rgb(pal.editor_bg)))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(move |_, _window, cx| {
                entity.update(cx, |this, cx| this.set_theme(light, cx));
            })
            .child(label)
            .into_any_element()
    }

    /// Centered settings panel (opened from the app menu or Ctrl+,).
    fn settings_panel(&self, entity: &Entity<Self>, pal: &Palette) -> AnyElement {
        let panel = div()
            .id("settings-panel")
            .w(px(400.0))
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .bg(rgb(pal.surface))
            .border_1()
            .border_color(rgb(pal.border))
            .on_mouse_down(MouseButton::Left, |_, _window, cx| {
                cx.stop_propagation();
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().font_semibold().text_color(rgb(pal.text)).child("Settings"))
                    .child(
                        div()
                            .id("settings-close-x")
                            .px_1()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .hover(|style| style.text_color(rgb(pal.text)))
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click({
                                let entity = entity.clone();
                                move |_, _window, cx| {
                                    entity.update(cx, |this, cx| {
                                        this.settings_open = false;
                                        cx.notify();
                                    });
                                }
                            })
                            .child("✕"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().text_color(rgb(pal.text)).child("Editor font size"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(self.settings_button(entity, pal, "font-dec", "−", |this, cx| {
                                this.zoom_by(-1.0, cx);
                            }))
                            .child(
                                div()
                                    .min_w(px(44.0))
                                    .text_center()
                                    .text_sm()
                                    .text_color(rgb(pal.muted))
                                    .child(format!("{:.0}px", self.settings.font_size)),
                            )
                            .child(self.settings_button(entity, pal, "font-inc", "+", |this, cx| {
                                this.zoom_by(1.0, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().text_color(rgb(pal.text)).child("Theme"))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(self.theme_button(
                                entity,
                                pal,
                                "theme-dark",
                                "Dark",
                                self.settings.theme != "light",
                                false,
                            ))
                            .child(self.theme_button(
                                entity,
                                pal,
                                "theme-light",
                                "Light",
                                self.settings.theme == "light",
                                true,
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().text_color(rgb(pal.text)).child("Restore session on startup"))
                    .child(
                        div()
                            .id("toggle-session")
                            .w(px(18.0))
                            .h(px(18.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_1()
                            .border_color(rgb(pal.border))
                            .bg(rgb(pal.bg))
                            .text_xs()
                            .text_color(rgb(pal.accent))
                            .hover(|style| style.bg(rgb(pal.editor_bg)))
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click({
                                let entity = entity.clone();
                                move |_, _window, cx| {
                                    entity.update(cx, |this, cx| {
                                        this.settings.restore_session =
                                            !this.settings.restore_session;
                                        this.settings.save();
                                        cx.notify();
                                    });
                                }
                            })
                            .child(if self.settings.restore_session { "✓" } else { "" }),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(pal.muted))
                    .child("When on, unsaved drafts are also restored after a crash. Off by default (classic Notepad behavior)."),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .child(
                        div()
                            .id("settings-done")
                            .px_3()
                            .py_1()
                            .border_1()
                            .border_color(rgb(pal.border))
                            .bg(rgb(pal.editor_bg))
                            .text_sm()
                            .text_color(rgb(pal.text))
                            .hover(|style| style.bg(rgb(pal.surface)))
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click({
                                let entity = entity.clone();
                                move |_, _window, cx| {
                                    entity.update(cx, |this, cx| {
                                        this.settings_open = false;
                                        cx.notify();
                                    });
                                }
                            })
                            .child("Done"),
                    ),
            );
        div()
            .id("settings-overlay")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0.0, 0.0, 0.0, 0.55))
            .on_mouse_down(MouseButton::Left, {
                let entity = entity.clone();
                move |_, _window, cx| {
                    entity.update(cx, |this, cx| {
                        this.settings_open = false;
                        cx.notify();
                    });
                }
            })
            .child(panel)
            .into_any_element()
    }

    /// Custom in-app confirmation prompt (never a native OS dialog):
    /// dimmed backdrop, squared panel, Save / Don't Save / Cancel.
    fn prompt_overlay(&self, entity: &Entity<Self>, pal: &Palette) -> AnyElement {
        let Some(request) = self.prompt_state else {
            return div().into_any_element();
        };
        let (title, save_label) = match request {
            PromptRequest::CloseTab(id) => {
                let name = self
                    .docs
                    .iter()
                    .find(|doc| doc.id == id)
                    .map(|doc| doc.title())
                    .unwrap_or_else(|| "this file".to_string());
                (format!("Save changes to \"{name}\"?"), "Save")
            }
            PromptRequest::CloseWindow => {
                ("Save changes before closing?".to_string(), "Save All")
            }
        };
        let entity_cancel = entity.clone();
        let entity_dont = entity.clone();
        let entity_save = entity.clone();
        let panel = div()
            .id("prompt-panel")
            .w(px(400.0))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .bg(rgb(pal.surface))
            .border_1()
            .border_color(rgb(pal.border))
            .on_mouse_down(MouseButton::Left, |_, _window, cx| {
                cx.stop_propagation();
            })
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(rgb(pal.text))
                    .child(title),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(pal.muted))
                    .child("Unsaved changes will be lost if you don't save."),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        div()
                            .id("prompt-cancel")
                            .px_3()
                            .py_1()
                            .border_1()
                            .border_color(rgb(pal.border))
                            .bg(rgb(pal.bg))
                            .text_sm()
                            .text_color(rgb(pal.text))
                            .hover(|style| style.bg(rgb(pal.editor_bg)))
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(move |_, _window, cx| {
                                entity_cancel.update(cx, |this, cx| this.prompt_cancel(cx));
                            })
                            .child("Cancel"),
                    )
                    .child(
                        div()
                            .id("prompt-dont-save")
                            .px_3()
                            .py_1()
                            .border_1()
                            .border_color(rgb(pal.border))
                            .bg(rgb(pal.bg))
                            .text_sm()
                            .text_color(rgb(0xE5534B))
                            .hover(|style| style.bg(rgb(pal.editor_bg)))
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(move |_, window, cx| {
                                entity_dont.update(cx, |this, cx| {
                                    this.prompt_dont_save(window, cx);
                                });
                            })
                            .child("Don't Save"),
                    )
                    .child(
                        div()
                            .id("prompt-save")
                            .px_3()
                            .py_1()
                            .bg(rgb(pal.accent))
                            .text_sm()
                            .text_color(rgb(0xFFFFFF))
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(move |_, window, cx| {
                                entity_save.update(cx, |this, cx| {
                                    this.prompt_save(window, cx);
                                });
                            })
                            .child(save_label),
                    ),
            );
        div()
            .id("prompt-overlay")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0.0, 0.0, 0.0, 0.55))
            .on_mouse_down(MouseButton::Left, {
                let entity = entity.clone();
                move |_, _window, cx| {
                    entity.update(cx, |this, cx| this.prompt_cancel(cx));
                }
            })
            .child(panel)
            .into_any_element()
    }

    fn goto_bar(&self, pal: &Palette) -> impl IntoElement {
        let bar = div()
            .h(px(30.0))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .bg(rgb(pal.bg))
            .border_t_1()
            .border_color(rgb(pal.border))
            .text_xs()
            .text_color(rgb(pal.muted))
            .child("Go to line:");
        match &self.goto_input {
            Some(input) => bar
                .child(Input::new(input).w(px(180.0)))
                .child("Enter to jump · Esc / click away to cancel"),
            None => bar,
        }
    }

    fn status_bar(&self, cx: &App, pal: &Palette) -> impl IntoElement {
        let (left, language, encoding, eol, wrap) = match self.active_doc() {
            Some(doc) => {
                let state = doc.editor.read(cx);
                let pos = state.cursor_position();
                let selected = state.selected_range();
                let count = selected.end.saturating_sub(selected.start);
                let mut left = format!("Ln {}, Col {}", pos.line + 1, pos.character + 1);
                if count > 0 {
                    left.push_str(&format!("  ({count} selected)"));
                }
                (
                    left,
                    language_label(doc.language),
                    doc.encoding.label().to_string(),
                    doc.eol.label().to_string(),
                    doc.wrap,
                )
            }
            None => (
                "Ln 1, Col 1".to_string(),
                "Plain Text".to_string(),
                "UTF-8".to_string(),
                "LF".to_string(),
                true,
            ),
        };
        let left = match &self.status_msg {
            Some(message) => message.clone(),
            None => left,
        };
        div()
            .h(px(STATUS_BAR_H))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .px_2()
            .bg(rgb(pal.bg))
            .border_t_1()
            .border_color(rgb(pal.border))
            .text_xs()
            .text_color(rgb(pal.muted))
            .child(div().min_w_0().overflow_hidden().text_ellipsis().child(left))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap_3()
                    .child(language)
                    .child(encoding)
                    .child(eol)
                    .child(
                        div()
                            .text_color(if wrap { rgb(pal.accent) } else { rgb(pal.muted) })
                            .child(if wrap { "Wrap" } else { "No Wrap" }),
                    ),
            )
    }
}

/// Adapter so `.on_click` handlers can call view methods with `window`.
fn cx_listener<F>(entity: &Entity<AppView>, f: F) -> impl Fn(&ClickEvent, &mut Window, &mut App)
where
    F: Fn(&mut AppView, &ClickEvent, &mut Window, &mut Context<AppView>) + 'static,
{
    let entity = entity.clone();
    move |event, window, cx| {
        entity.update(cx, |this, cx| f(this, event, window, cx));
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.first_frame_profiled {
            self.first_frame_profiled = true;
            prof("first frame");
            window.on_next_frame(|_, _| prof("first frame presented"));
        }
        if self.goto_pending {
            self.goto_submit(window, cx);
        }
        // Keep the OS window title (taskbar / Alt-Tab) in sync with the tab.
        let desired_title = match self.active_doc() {
            Some(doc) => {
                let dot = if doc.dirty { "● " } else { "" };
                format!("{dot}{} — notepad-rs", doc.title())
            }
            None => "notepad-rs".to_string(),
        };
        if desired_title != self.title_cache {
            window.set_window_title(&desired_title);
            self.title_cache = desired_title;
        }

        let entity = cx.entity().clone();
        let pal = self.palette;
        let menu_panel = self.app_menu(&entity, &pal);
        let settings_panel_el = self.settings_panel(&entity, &pal);
        let prompt_el = self.prompt_overlay(&entity, &pal);
        let editor_area = match self.active_doc() {
            Some(doc) => Editor::new(&doc.editor).bordered(false).size_full().into_any_element(),
            None => div().size_full().into_any_element(),
        };

        div()
            .id("workspace")
            .relative()
            .key_context("NotepadRs")
            .on_action({
                let entity = entity.clone();
                move |_: &NewTab, window, cx| {
                    entity.update(cx, |this, cx| this.new_tab(window, cx));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &OpenFile, window, cx| {
                    entity.update(cx, |this, cx| this.open_dialog(window, cx));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &SaveFile, window, cx| {
                    entity.update(cx, |this, cx| this.save_active(window, cx));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &SaveAsFile, window, cx| {
                    entity.update(cx, |this, cx| this.save_as(window, cx));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &CloseTab, window, cx| {
                    entity.update(cx, |this, cx| {
                        let index = this.active;
                        this.close_doc_request(window, cx, index);
                    });
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &NextTab, window, cx| {
                    entity.update(cx, |this, cx| this.cycle_tab(window, cx, true));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &PrevTab, window, cx| {
                    entity.update(cx, |this, cx| this.cycle_tab(window, cx, false));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &ToggleWrap, window, cx| {
                    entity.update(cx, |this, cx| this.toggle_wrap(window, cx));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &GotoLine, window, cx| {
                    entity.update(cx, |this, cx| this.open_goto(window, cx));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &ZoomIn, _window, cx| {
                    entity.update(cx, |this, cx| this.zoom_by(1.0, cx));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &ZoomOut, _window, cx| {
                    entity.update(cx, |this, cx| this.zoom_by(-1.0, cx));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &ResetZoom, _window, cx| {
                    entity.update(cx, |this, cx| this.zoom_reset(cx));
                }
            })
            .on_action(move |_: &Quit, window, _cx| {
                window.remove_window();
            })
            .on_action({
                let entity = entity.clone();
                move |_: &OpenSettings, _window, cx| {
                    entity.update(cx, |this, cx| {
                        this.settings_open = true;
                        this.menu_open = false;
                        cx.notify();
                    });
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &BookmarkToggle, window, cx| {
                    entity.update(cx, |this, cx| this.toggle_bookmark(window, cx));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &BookmarkNext, window, cx| {
                    entity.update(cx, |this, cx| this.bookmark_jump(window, cx, true));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &BookmarkPrev, window, cx| {
                    entity.update(cx, |this, cx| this.bookmark_jump(window, cx, false));
                }
            })
            .on_drop({
                let entity = entity.clone();
                move |paths: &ExternalPaths, window, cx| {
                    let paths = paths.0.clone();
                    entity.update(cx, |this, cx| {
                        for path in paths {
                            this.open_path(window, cx, path);
                        }
                    });
                }
            })
            .v_flex()
            .size_full()
            .bg(rgb(pal.bg))
            .text_color(rgb(pal.text))
            .child(self.title_bar(&entity, window, &pal))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .bg(rgb(pal.editor_bg))
                    .child(editor_area),
            )
            .when(self.goto_open, |this| this.child(self.goto_bar(&pal)))
            .child(self.status_bar(cx, &pal))
            .when(self.menu_open, {
                let entity = entity.clone();
                move |this| {
                    let catcher_entity = entity.clone();
                    this.child(
                        div()
                            .id("menu-catcher")
                            .absolute()
                            .inset_0()
                            .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                                catcher_entity.update(cx, |this, cx| {
                                    this.menu_open = false;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(menu_panel)
                }
            })
            .when(self.settings_open, move |this| this.child(settings_panel_el))
            .when(self.prompt_state.is_some(), move |this| this.child(prompt_el))
    }
}

// ---------------------------------------------------------------------------
// Single instance via named pipe: every launch forwards its files to the
// one running window as new tabs — like Windows 11 Notepad, never a new
// window per file.
// ---------------------------------------------------------------------------

fn pipe_name_wide() -> Vec<u16> {
    // NOTEPAD_PIPE_NAME overrides the pipe for parallel test instances.
    let name = std::env::var("NOTEPAD_PIPE_NAME")
        .unwrap_or_else(|_| "notepad-rs-main".to_string());
    format!("\\\\.\\pipe\\{name}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect()
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateNamedPipeW(
        name: *const u16,
        open_mode: u32,
        pipe_mode: u32,
        max_instances: u32,
        out_size: u32,
        in_size: u32,
        timeout: u32,
        security: *const std::ffi::c_void,
    ) -> isize;
    fn ConnectNamedPipe(handle: isize, overlapped: *mut std::ffi::c_void) -> i32;
    fn DisconnectNamedPipe(handle: isize) -> i32;
    fn CloseHandle(handle: isize) -> i32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share_mode: u32,
        security: *const std::ffi::c_void,
        creation: u32,
        flags: u32,
        template: isize,
    ) -> isize;
    fn ReadFile(
        handle: isize,
        buffer: *mut u8,
        len: u32,
        read: *mut u32,
        overlapped: *mut std::ffi::c_void,
    ) -> i32;
    fn WriteFile(
        handle: isize,
        buffer: *const u8,
        len: u32,
        written: *mut u32,
        overlapped: *mut std::ffi::c_void,
    ) -> i32;
    fn GetLastError() -> u32;
}

fn create_pipe() -> isize {
    // PIPE_ACCESS_INBOUND | PIPE_WAIT, byte-mode, single instance.
    unsafe {
        CreateNamedPipeW(
            pipe_name_wide().as_ptr(),
            1,
            0,
            1,
            4096,
            4096,
            0,
            std::ptr::null(),
        )
    }
}

fn pipe_server_loop(
    mut handle: isize,
    tx: std::sync::mpsc::Sender<Vec<PathBuf>>,
) {
    loop {
        let connected = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
        if connected == 0 && unsafe { GetLastError() } != 535 {
            // ERROR_PIPE_CONNECTED (535) means a client beat us to it.
            unsafe {
                DisconnectNamedPipe(handle);
                CloseHandle(handle);
            }
            handle = create_pipe();
            if handle == -1 {
                break;
            }
            continue;
        }
        let mut data: Vec<u8> = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            let mut read: u32 = 0;
            let ok = unsafe {
                ReadFile(handle, buf.as_mut_ptr(), buf.len() as u32, &mut read, std::ptr::null_mut())
            };
            if ok == 0 || read == 0 {
                break;
            }
            data.extend_from_slice(&buf[..read as usize]);
        }
        unsafe {
            DisconnectNamedPipe(handle);
            CloseHandle(handle);
        }
        let paths: Vec<PathBuf> = String::from_utf8_lossy(&data)
            .lines()
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect();
        if tx.send(paths).is_err() {
            break;
        }
        handle = create_pipe();
        if handle == -1 {
            break;
        }
    }
}

fn connect_and_send(cli_files: &[PathBuf]) -> bool {
    for _ in 0..30 {
        let handle = unsafe {
            CreateFileW(
                pipe_name_wide().as_ptr(),
                0x4000_0000, // GENERIC_WRITE
                0,
                std::ptr::null(),
                3, // OPEN_EXISTING
                0,
                0,
            )
        };
        if handle != -1 {
            let mut payload = String::new();
            for path in cli_files {
                payload.push_str(&path.to_string_lossy());
                payload.push('\n');
            }
            let bytes = payload.as_bytes();
            if !bytes.is_empty() {
                let mut written: u32 = 0;
                unsafe {
                    WriteFile(
                        handle,
                        bytes.as_ptr(),
                        bytes.len() as u32,
                        &mut written,
                        std::ptr::null_mut(),
                    );
                }
            }
            unsafe {
                CloseHandle(handle);
            }
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

enum InstanceRole {
    Secondary,
    Primary(std::sync::mpsc::Receiver<Vec<PathBuf>>),
}

fn single_instance_start(cli_files: &[PathBuf]) -> InstanceRole {
    loop {
        let handle = create_pipe();
        if handle != -1 {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || pipe_server_loop(handle, tx));
            return InstanceRole::Primary(rx);
        }
        let error = unsafe { GetLastError() };
        if error == 5 || error == 231 {
            // ERROR_ACCESS_DENIED / ERROR_PIPE_BUSY: a primary already owns
            // the pipe. Forward our files to it and exit.
            if connect_and_send(cli_files) {
                return InstanceRole::Secondary;
            }
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        // Unexpected failure: run standalone (forwarding channel stays silent).
        let (_tx, rx) = std::sync::mpsc::channel();
        return InstanceRole::Primary(rx);
    }
}

/// Startup profiling: `NOTEPAD_PROFILE=1` prints millisecond timestamps
/// (process start -> first frame) to stderr for launch-latency work.
fn prof(label: &str) {
    static PROFILE: std::sync::OnceLock<(bool, std::time::Instant)> =
        std::sync::OnceLock::new();
    let (enabled, start) = PROFILE.get_or_init(|| {
        (
            std::env::var_os("NOTEPAD_PROFILE").is_some(),
            std::time::Instant::now(),
        )
    });
    if *enabled {
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        eprintln!("[{:>5}ms] {label} @{epoch}", start.elapsed().as_millis());
    }
}

fn main() {
    prof("main start");
    let cli_files: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .collect();

    match single_instance_start(&cli_files) {
        InstanceRole::Secondary => return,
        InstanceRole::Primary(ipc_rx) => run_app(cli_files, ipc_rx),
    }
}

fn run_app(cli_files: Vec<PathBuf>, ipc_rx: std::sync::mpsc::Receiver<Vec<PathBuf>>) {
    prof("single-instance done");
    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx| {
            prof("platform+closure start");
            // Fast path: paint a placeholder window immediately. Full
            // gpui-kit init (theme registry + component registration,
            // ~200ms) runs in a spawned task right after, then the real
            // editor swaps in. Perceived startup is the placeholder.
            let shell = cx.new(|_| ShellView { inner: None });
            let shell_for_spawn = shell.clone();
            let mut window_options = TitleBar::window_options();
            window_options.show = false;
            cx.open_window(window_options, move |window, cx| {
                prof("window build start");
                force_square_corners(window);
                let shell = shell_for_spawn.clone();
                shell.update(cx, |_this, cx| {
                    cx.spawn_in(window, async move |view, cx| {
                        view.update_in(cx, |this, window, cx| {
                            gpui_kit::init(cx);
                            prof("gpui-kit init done (deferred)");

                            // Dark + squared-off: switch mode first (loading
                            // a theme resets radius), then square every
                            // radius and kill shadows.
                            let startup_settings = Settings::load();
                            Theme::change(
                                if startup_settings.theme == "light" {
                                    ThemeMode::Light
                                } else {
                                    ThemeMode::Dark
                                },
                                None,
                                cx,
                            );
                            let initial_font_size = startup_settings.font_size;
                            Theme::update(cx, |theme| {
                                theme.radius = px(0.0);
                                theme.radius_lg = px(0.0);
                                theme.window_radius = px(0.0);
                                theme.shadow = false;
                                theme.mono_font_size = px(initial_font_size);
                            });

                            cx.bind_keys([
                                KeyBinding::new("ctrl-n", NewTab, Some("NotepadRs")),
                                KeyBinding::new("ctrl-o", OpenFile, Some("NotepadRs")),
                                KeyBinding::new("ctrl-s", SaveFile, Some("NotepadRs")),
                                KeyBinding::new("ctrl-shift-s", SaveAsFile, Some("NotepadRs")),
                                KeyBinding::new("ctrl-w", CloseTab, Some("NotepadRs")),
                                KeyBinding::new("ctrl-tab", NextTab, Some("NotepadRs")),
                                KeyBinding::new("ctrl-shift-tab", PrevTab, Some("NotepadRs")),
                                KeyBinding::new("alt-z", ToggleWrap, Some("NotepadRs")),
                                KeyBinding::new("ctrl-g", GotoLine, Some("NotepadRs")),
                                KeyBinding::new("ctrl-=", ZoomIn, Some("NotepadRs")),
                                KeyBinding::new("ctrl-shift-=", ZoomIn, Some("NotepadRs")),
                                KeyBinding::new("ctrl--", ZoomOut, Some("NotepadRs")),
                                KeyBinding::new("ctrl-0", ResetZoom, Some("NotepadRs")),
                                KeyBinding::new("ctrl-q", Quit, Some("NotepadRs")),
                                KeyBinding::new("ctrl-,", OpenSettings, Some("NotepadRs")),
                                KeyBinding::new("ctrl-f2", BookmarkToggle, Some("NotepadRs")),
                                KeyBinding::new("f2", BookmarkNext, Some("NotepadRs")),
                                KeyBinding::new("shift-f2", BookmarkPrev, Some("NotepadRs")),
                            ]);

                            let app_view = cx.new(|_| AppView::new());
                            this.inner = Some(app_view.clone());
                            app_view.update(cx, |this, cx| {
                                this.restore_startup(window, cx, &cli_files);
                                prof("restore done");
                                // Forward files handed to secondary launches
                                // into this window as tabs (single instance).
                                cx.spawn_in(window, async move |view, cx| {
                                    loop {
                                        cx.background_executor()
                                            .timer(Duration::from_millis(50))
                                            .await;
                                        let mut batch: Vec<PathBuf> = Vec::new();
                                        let mut got = false;
                                        loop {
                                            match ipc_rx.try_recv() {
                                                Ok(paths) => {
                                                    got = true;
                                                    batch.extend(paths);
                                                }
                                                Err(_) => break,
                                            }
                                        }
                                        if got {
                                            view.update_in(cx, |this, window, cx| {
                                                for path in batch {
                                                    this.open_path(window, cx, path);
                                                }
                                                window.activate_window();
                                            })
                                            .ok();
                                        }
                                    }
                                })
                                .detach();
                                let app_entity = app_view.clone();
                                window.on_window_should_close(cx, move |window, cx| {
                                    app_entity.update(cx, |this, cx| {
                                        this.handle_should_close(window, cx)
                                    })
                                });
                            });
                            cx.notify();
                            // Reveal only when the next frame (the real
                            // editor, just swapped in) is about to render:
                            // no blank window flash, it appears complete.
                            window.on_next_frame(|window, _cx| {
                                show_window_api(window);
                                prof("window shown");
                            });
                            // Fallback: if the next-frame callback somehow
                            // never fires for a hidden window, show anyway
                            // shortly after (placeholder/editor whichever is
                            // current beats staying hidden forever).
                            cx.spawn_in(window, async move |view, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(50))
                                    .await;
                                view.update_in(cx, |_, window, _cx| {
                                    show_window_api(window);
                                    prof("window shown (fallback timer)");
                                })
                                .ok();
                            })
                            .detach();
                        })
                        .ok();
                    })
                    .detach();
                });
                shell
            })
            .detach_and_log_err(cx);
        });
}

#[cfg(test)]
mod tests {
    // Specific imports only: `super::*` would re-import GPUI's `#[test]`
    // macro and shadow the built-in one.
    use super::{decode, encode, Eol, EncodingKind};

    fn roundtrip(bytes: &[u8]) -> Vec<u8> {
        let (text, kind, eol) = decode(bytes);
        encode(&text, kind, eol)
    }

    #[test]
    fn utf8_crlf_roundtrips_byte_identical() {
        let bytes = b"a\r\nb\r\n".to_vec();
        let (text, kind, eol) = decode(&bytes);
        assert_eq!(text, "a\nb\n");
        assert_eq!(kind, EncodingKind::Utf8);
        assert_eq!(eol, Eol::Crlf);
        assert_eq!(encode(&text, kind, eol), bytes);
    }

    #[test]
    fn utf8_bom_roundtrips_byte_identical() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"hi\n");
        assert_eq!(roundtrip(&bytes), bytes);
    }

    #[test]
    fn utf16le_bom_roundtrips_byte_identical() {
        // "x\n" in UTF-16LE with BOM, as legacy Notepad wrote it.
        let bytes = vec![0xFF, 0xFE, b'x', 0x00, b'\n', 0x00];
        let (text, kind, eol) = decode(&bytes);
        assert_eq!(text, "x\n");
        assert_eq!(kind, EncodingKind::Utf16LeBom);
        assert_eq!(eol, Eol::Lf);
        assert_eq!(encode(&text, kind, eol), bytes);
    }

    #[test]
    fn windows1252_roundtrips_byte_identical() {
        let bytes = vec![0xE9, b'\n']; // é in Windows-1252, invalid UTF-8
        let (text, kind, _) = decode(&bytes);
        assert_eq!(text, "\u{00E9}\n");
        assert_eq!(kind, EncodingKind::Win1252);
        assert_eq!(encode(&text, kind, Eol::Lf), bytes);
    }

    #[test]
    fn cr_only_roundtrips_byte_identical() {
        let bytes = b"a\rb\r".to_vec();
        let (_, _, eol) = decode(&bytes);
        assert_eq!(eol, Eol::Cr);
        assert_eq!(roundtrip(&bytes), bytes);
    }
}
