//! In-editor file / folder picker (replaces the OS dialogs): opens in place
//! of the text, laid out like File Explorer but drawn in our ink style.
//!
//! Places + drives on the left; Name / Modified / Size on the right.
//! Keys: ↑↓ move, Enter open, Backspace up, Esc cancel, typing filters
//! (or names the file when saving); a typed full path jumps there.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use windows::Win32::UI::Input::KeyboardAndMouse::*;

use super::*;
use crate::gfx::{Align, Font, Icon};
use crate::platform::window::{Host, Mods};
use crate::ui::input::InputKey;

pub type AfterSave = fn(&mut App, &mut Host, u64);

#[derive(Clone, Copy)]
pub enum PickMode {
    Open,
    SaveAs(u64, Option<AfterSave>),
    Folder,
}

#[derive(Clone)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

pub struct Picker {
    pub mode: PickMode,
    /// Current folder; empty = "This PC" (drives).
    pub dir: PathBuf,
    all: Vec<Entry>,
    pub shown: Vec<usize>,
    pub selected: usize,
    pub scroll: f32,
    pub input: TextInput,
    back: Vec<PathBuf>,
    confirm: Option<PathBuf>,
    pub message: Option<String>,
    places: Vec<(Icon, String, PathBuf)>,
    crumbs: Vec<PathBuf>,
}

const ROW_H: f32 = 28.0;
const PLACES_W: f32 = 200.0;

fn drives() -> Vec<PathBuf> {
    let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    (0..26u8).filter(|i| mask & (1 << i) != 0).map(|i| PathBuf::from(format!("{}:\\", (b'A' + i) as char))).collect()
}

fn read_dir(dir: &Path) -> Result<Vec<Entry>, String> {
    if dir.as_os_str().is_empty() {
        return Ok(drives()
            .into_iter()
            .map(|d| Entry { name: d.display().to_string(), path: d, is_dir: true, size: 0, modified: None })
            .collect());
    }
    let rd = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut out: Vec<Entry> = rd
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            // Like Explorer's default view: skip hidden / system entries
            // (desktop.ini, the "My Music" junctions...).
            use std::os::windows::fs::MetadataExt;
            const HIDDEN: u32 = 0x2;
            const SYSTEM: u32 = 0x4;
            if meta.file_attributes() & (HIDDEN | SYSTEM) != 0 {
                return None;
            }
            Some(Entry {
                name: e.file_name().to_string_lossy().into_owned(),
                path: e.path(),
                is_dir: meta.is_dir(),
                size: meta.len(),
                modified: meta.modified().ok(),
            })
        })
        .collect();
    out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(out)
}

/// "2026-12-12 03:48" in local-ish time (UTC offset ignored: it's a hint).
fn fmt_time(t: SystemTime) -> String {
    let secs = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", rem / 3600, rem % 3600 / 60)
}

fn fmt_size(n: u64) -> String {
    match n {
        n if n < 1024 => format!("{n} B"),
        n if n < 1024 * 1024 => format!("{:.1} KB", n as f64 / 1024.0),
        n if n < 1024 * 1024 * 1024 => format!("{:.1} MB", n as f64 / 1048576.0),
        n => format!("{:.1} GB", n as f64 / 1073741824.0),
    }
}

fn known(var: &str, sub: &str) -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os(var)?).join(sub);
    p.is_dir().then_some(p)
}

impl Picker {
    fn new(mode: PickMode, dir: PathBuf, name: &str, extra: Vec<(Icon, String, PathBuf)>) -> Picker {
        let mut places = vec![];
        for (label, sub) in [("Home", ""), ("Desktop", "Desktop"), ("Documents", "Documents"), ("Downloads", "Downloads")] {
            if let Some(p) = known("USERPROFILE", sub) {
                places.push((if sub.is_empty() { Icon::Folder } else { Icon::FolderOpen }, label.to_string(), p));
            }
        }
        places.extend(extra);
        places.push((Icon::Files, "This PC".to_string(), PathBuf::new()));
        let placeholder = match mode {
            PickMode::SaveAs(..) => "File name",
            _ => "Filter, or type a path",
        };
        let mut input = TextInput::new(placeholder);
        if let PickMode::SaveAs(..) = mode {
            input.set(name);
            // Select the name without the extension, like Explorer.
            input.select_all();
        }
        let mut p = Picker {
            mode,
            dir: PathBuf::new(),
            all: Vec::new(),
            shown: Vec::new(),
            selected: 0,
            scroll: 0.0,
            input,
            back: Vec::new(),
            confirm: None,
            message: None,
            places,
            crumbs: Vec::new(),
        };
        p.go(dir, false);
        p
    }

    fn go(&mut self, dir: PathBuf, remember: bool) {
        match read_dir(&dir) {
            Ok(entries) => {
                if remember && self.dir != dir {
                    self.back.push(self.dir.clone());
                }
                self.dir = dir;
                self.all = entries;
                self.message = None;
                self.selected = 0;
                self.scroll = 0.0;
                self.confirm = None;
                if !matches!(self.mode, PickMode::SaveAs(..)) {
                    self.input.set("");
                }
                self.refilter();
            }
            Err(e) => self.message = Some(e),
        }
    }

    fn refilter(&mut self) {
        let q = if matches!(self.mode, PickMode::SaveAs(..)) { String::new() } else { self.input.text().to_lowercase() };
        let folders_only = matches!(self.mode, PickMode::Folder);
        self.shown = self
            .all
            .iter()
            .enumerate()
            .filter(|(_, e)| (!folders_only || e.is_dir) && (q.is_empty() || q.contains(['\\', ':']) || e.name.to_lowercase().contains(&q)))
            .map(|(i, _)| i)
            .collect();
        self.selected = self.selected.min(self.shown.len().saturating_sub(1));
    }

    fn up(&mut self) {
        if self.dir.as_os_str().is_empty() {
            return;
        }
        let parent = self.dir.parent().map(Path::to_path_buf).unwrap_or_default();
        self.go(parent, true);
    }

    fn selected_entry(&self) -> Option<&Entry> {
        self.shown.get(self.selected).map(|i| &self.all[*i])
    }
}

/// What confirming the picker asks the app to do.
enum Outcome {
    None,
    OpenFile(PathBuf),
    SaveTo(u64, PathBuf, Option<AfterSave>),
    PickFolder(PathBuf),
}

impl App {
    /// Start folder: the current file's folder, else the open folder, else Documents.
    fn picker_start(&self) -> PathBuf {
        self.doc()
            .path
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .or_else(|| self.folder.as_ref().map(|f| f.root.clone()))
            .or_else(|| known("USERPROFILE", "Documents"))
            .unwrap_or_default()
    }

    pub(super) fn open_picker(&mut self, mode: PickMode, name: &str) {
        let mut extra = Vec::new();
        if let Some(f) = &self.folder {
            extra.push((Icon::FolderOpen, f.name(), f.root.clone()));
        }
        let start = match mode {
            PickMode::Folder => self.folder.as_ref().map(|f| f.root.parent().map(Path::to_path_buf).unwrap_or_default()).unwrap_or_else(|| self.picker_start()),
            _ => self.picker_start(),
        };
        self.picker = Some(Picker::new(mode, start, name, extra));
        self.git = None;
        self.agent_open = false;
        self.close_terminal();
        self.focus = Focus::Picker;
        self.close_bar();
        self.menu = None;
        self.rail_open = false;
    }

    pub(super) fn close_picker(&mut self) {
        self.picker = None;
        if self.focus == Focus::Picker {
            self.focus = Focus::Editor;
        }
    }

    fn picker_confirm(&mut self, host: &mut Host, activate: bool) {
        let Some(p) = &mut self.picker else { return };
        let typed = p.input.text();
        let outcome = match p.mode {
            PickMode::SaveAs(id, then) => {
                let name = typed.trim().to_string();
                if name.is_empty() {
                    p.message = Some("Type a file name".into());
                    Outcome::None
                } else {
                    let target = if Path::new(&name).is_absolute() { PathBuf::from(&name) } else { p.dir.join(&name) };
                    if target.is_dir() {
                        p.go(target, true);
                        Outcome::None
                    } else if target.exists() && p.confirm.as_ref() != Some(&target) {
                        p.message = Some(format!("{} exists. Save again to replace it.", target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
                        p.confirm = Some(target);
                        Outcome::None
                    } else {
                        Outcome::SaveTo(id, target, then)
                    }
                }
            }
            _ if typed.contains(['\\', ':']) => {
                // A typed path: jump to folders, open files.
                let target = PathBuf::from(typed.trim());
                if target.is_dir() {
                    p.go(target, true);
                    Outcome::None
                } else if target.is_file() && matches!(p.mode, PickMode::Open) {
                    Outcome::OpenFile(target)
                } else {
                    p.message = Some(format!("Not found: {}", target.display()));
                    Outcome::None
                }
            }
            PickMode::Open => match p.selected_entry().cloned() {
                Some(e) if e.is_dir => {
                    p.go(e.path, true);
                    Outcome::None
                }
                Some(e) => Outcome::OpenFile(e.path),
                None => Outcome::None,
            },
            PickMode::Folder => match p.selected_entry().cloned() {
                // Enter on a folder row descends; the button picks.
                Some(e) if activate && e.is_dir => {
                    p.go(e.path, true);
                    Outcome::None
                }
                _ if p.dir.as_os_str().is_empty() => Outcome::None,
                _ => Outcome::PickFolder(p.dir.clone()),
            },
        };
        match outcome {
            Outcome::None => {}
            Outcome::OpenFile(path) => {
                self.close_picker();
                self.open_path(&path);
                self.schedule_persist(host);
            }
            Outcome::SaveTo(id, path, then) => {
                self.close_picker();
                if let Some(i) = self.docs.iter().position(|d| d.id == id) {
                    if self.save_to(host, i, &path) {
                        if let Some(f) = then {
                            f(self, host, id);
                        }
                    }
                }
            }
            Outcome::PickFolder(dir) => {
                self.close_picker();
                self.folder = Some(folder::FolderTree::new(dir));
                self.folder_collapsed = false;
                if !self.rail_pinned {
                    self.rail_open = true;
                }
                self.schedule_persist(host);
            }
        }
    }

    pub(super) fn picker_key(&mut self, host: &mut Host, k: VIRTUAL_KEY, mods: Mods) -> bool {
        let Some(p) = &mut self.picker else { return false };
        let n = p.shown.len();
        match k {
            VK_ESCAPE => self.close_picker(),
            VK_UP if mods.alt => p.up(),
            VK_DOWN => p.selected = if n == 0 { 0 } else { (p.selected + 1).min(n - 1) },
            VK_UP => p.selected = p.selected.saturating_sub(1),
            VK_NEXT => p.selected = (p.selected + 12).min(n.saturating_sub(1)),
            VK_PRIOR => p.selected = p.selected.saturating_sub(12),
            VK_HOME if p.input.is_empty() => p.selected = 0,
            VK_END if p.input.is_empty() => p.selected = n.saturating_sub(1),
            VK_RETURN => self.picker_confirm(host, true),
            VK_BACK if p.input.is_empty() || (mods.alt) => p.up(),
            VK_LEFT if mods.alt => {
                if let Some(prev) = p.back.pop() {
                    p.go(prev, false);
                }
            }
            _ => match p.input.key(self.hwnd, k.0, mods) {
                InputKey::Changed => {
                    p.confirm = None;
                    p.refilter();
                }
                InputKey::Handled => {}
                InputKey::Ignored => return false,
            },
        }
        self.bump_caret(host);
        true
    }

    pub(super) fn picker_char(&mut self, c: char) {
        if let Some(p) = &mut self.picker {
            p.input.char(c);
            p.confirm = None;
            p.refilter();
        }
    }

    pub(super) fn picker_click(&mut self, host: &mut Host, target: Target, x: f32, clicks: u32, shift: bool) {
        let Some(p) = &mut self.picker else { return };
        match target {
            Target::PickerRow(i) => {
                p.selected = i;
                if clicks >= 2 {
                    self.picker_confirm(host, true);
                }
            }
            Target::PickerPlace(i) => {
                if let Some((_, _, path)) = p.places.get(i).cloned() {
                    p.go(path, true);
                }
            }
            Target::PickerCrumb(i) => {
                if let Some(path) = p.crumbs.get(i).cloned() {
                    p.go(path, true);
                }
            }
            Target::PickerUp => p.up(),
            Target::PickerBack => {
                if let Some(prev) = p.back.pop() {
                    p.go(prev, false);
                }
            }
            Target::PickerInput => p.input.click(x, shift, clicks),
            Target::PickerConfirm => self.picker_confirm(host, false),
            Target::PickerCancel => self.close_picker(),
            _ => {}
        }
    }

    pub(super) fn picker_wheel(&mut self, dy: f32) {
        if let Some(p) = &mut self.picker {
            p.scroll = (p.scroll - dy * 3.0 * ROW_H).max(0.0);
        }
    }

    /// The picker page, drawn in place of the editor.
    pub(super) fn paint_picker(&mut self, area: Rect) {
        let t = self.theme.clone();
        let (focused, caret) = (self.focused, self.caret_on);
        let input_focus = self.focus == Focus::Picker && focused;
        let mouse = self.mouse;
        let page_h = self.size.1;
        let hovered = move |r: Rect| mouse.map(|(x, y)| r.contains(x, y)).unwrap_or(false);
        let Some(p) = &mut self.picker else { return };
        let gfx = &self.gfx;
        let mut hits: Vec<(Rect, Target)> = vec![(area, Target::PickerPage)];
        gfx.fill(Rect::new(area.x, 0.0, area.w, page_h), t.editor_bg);
        let x0 = area.x + 24.0;
        let w = area.w - 48.0;
        let mut y = area.y + 8.0;

        // Row 1: title chip, back / up, path crumbs.
        let title = match p.mode {
            PickMode::Open => "Open file",
            PickMode::SaveAs(..) => "Save as",
            PickMode::Folder => "Choose folder",
        };
        let tw = gfx.measure(title, Font::UiStrong) + 40.0;
        let tr = Rect::new(x0, y, tw, 26.0);
        gfx.fill(tr, t.editor_bg);
        gfx.sketch_rect(tr, t.accent.alpha(0.6), 1.0, 61);
        gfx.icon(if matches!(p.mode, PickMode::Folder) { Icon::FolderOpen } else { Icon::File }, Rect::new(tr.x + 9.0, tr.y + 6.0, 14.0, 14.0), t.accent, 1.0);
        gfx.text(title, Font::UiStrong, Rect::new(tr.x + 28.0, tr.y, tw - 32.0, 26.0), t.text, Align::Left);
        let mut cx = tr.right() + 10.0;
        for (label, target, enabled) in [("‹", Target::PickerBack, !p.back.is_empty()), ("↑", Target::PickerUp, !p.dir.as_os_str().is_empty())] {
            let r = Rect::new(cx, y, 26.0, 26.0);
            let hot = enabled && hovered(r);
            gfx.fill(r, if hot { t.hover } else { t.editor_bg });
            gfx.sketch_rect(r, if hot { t.text_muted } else { t.border_strong }, 1.0, cx as u32);
            gfx.text(label, Font::UiStrong, r, if enabled { t.text_muted } else { t.text_dim.alpha(0.5) }, Align::Center);
            hits.push((r, target));
            cx += 30.0;
        }
        // Path as clickable segments inside one chip.
        let mut segs: Vec<(String, PathBuf)> = vec![("This PC".into(), PathBuf::new())];
        let mut acc = PathBuf::new();
        for comp in p.dir.components() {
            acc.push(comp.as_os_str());
            if matches!(comp, std::path::Component::RootDir) {
                continue;
            }
            let label = comp.as_os_str().to_string_lossy().trim_end_matches('\\').to_string();
            let path = if acc.as_os_str().len() == 2 && acc.to_string_lossy().ends_with(':') { PathBuf::from(format!("{}\\", acc.display())) } else { acc.clone() };
            segs.push((label, path));
        }
        let path_r = Rect::new(cx + 6.0, y, (x0 + w - cx - 6.0).max(80.0), 26.0);
        gfx.fill(path_r, t.editor_bg);
        gfx.sketch_rect(path_r, t.border_strong, 1.0, 62);
        // Keep the tail visible when the path is long.
        let widths: Vec<f32> = segs.iter().map(|(l, _)| gfx.measure(l, Font::Ui) + 14.0).collect();
        let mut first = 0;
        while first + 1 < segs.len() && widths[first..].iter().sum::<f32>() + 16.0 * (segs.len() - first) as f32 > path_r.w - 16.0 {
            first += 1;
        }
        p.crumbs.clear();
        let mut sx = path_r.x + 6.0;
        for (k, (label, path)) in segs.iter().enumerate().skip(first) {
            if k > first {
                gfx.text("›", Font::Ui, Rect::new(sx, y, 12.0, 26.0), t.text_dim, Align::Center);
                sx += 14.0;
            }
            let r = Rect::new(sx, y + 3.0, widths[k], 20.0);
            if hovered(r) {
                gfx.fill(r, t.hover);
            }
            let last = k == segs.len() - 1;
            gfx.text(label, if last { Font::UiStrong } else { Font::Ui }, r, if last { t.text } else { t.text_muted }, Align::Center);
            hits.push((r, Target::PickerCrumb(p.crumbs.len())));
            p.crumbs.push(path.clone());
            sx += widths[k];
        }
        y += 38.0;

        // Row 2: input + confirm / cancel.
        let confirm = match p.mode {
            PickMode::Open => "Open",
            PickMode::SaveAs(..) => "Save",
            PickMode::Folder => "Select folder",
        };
        let bw = gfx.measure(confirm, Font::UiStrong) + 28.0;
        let cw = gfx.measure("Cancel", Font::Ui) + 28.0;
        let input_r = Rect::new(x0, y, w - bw - cw - 16.0, 28.0);
        gfx.fill(input_r, t.editor_bg);
        gfx.sketch_rect(input_r, if input_focus { t.accent.alpha(0.7) } else { t.border_strong }, 1.0, 63);
        let icon = if matches!(p.mode, PickMode::SaveAs(..)) { Icon::File } else { Icon::Search };
        gfx.icon(icon, Rect::new(input_r.x + 9.0, input_r.y + 7.0, 14.0, 14.0), t.text_dim, 1.0);
        p.input.paint_plain(gfx, &t, Rect::new(input_r.x + 30.0, input_r.y, input_r.w - 36.0, input_r.h), input_focus, caret);
        hits.push((input_r, Target::PickerInput));
        let br = Rect::new(input_r.right() + 8.0, y, bw, 28.0);
        let hot = hovered(br);
        gfx.fill(br, if hot { t.accent } else { t.accent.alpha(0.85) });
        gfx.text(confirm, Font::UiStrong, br, t.accent_text, Align::Center);
        hits.push((br, Target::PickerConfirm));
        let cr = Rect::new(br.right() + 8.0, y, cw, 28.0);
        let hot = hovered(cr);
        gfx.fill(cr, if hot { t.hover } else { t.editor_bg });
        gfx.sketch_rect(cr, t.border_strong, 1.0, 64);
        gfx.text("Cancel", Font::Ui, cr, t.text_muted, Align::Center);
        hits.push((cr, Target::PickerCancel));
        y += 40.0;
        if let Some(msg) = &p.message {
            gfx.text(msg, Font::UiSmall, Rect::new(x0, y - 8.0, w, 18.0), t.danger, Align::Left);
            y += 12.0;
        }

        // Places column.
        let body_h = (area.bottom() - y - 30.0).max(ROW_H * 3.0);
        let places_r = Rect::new(x0, y, PLACES_W, body_h);
        let mut py = y;
        let mut drive_header = false;
        for (k, (icon, label, path)) in p.places.iter().enumerate() {
            if label == "This PC" && !drive_header {
                py += 8.0;
                drive_header = true;
            }
            let r = Rect::new(places_r.x, py, places_r.w - 12.0, 26.0);
            let here = *path == p.dir;
            if here {
                gfx.fill(r, t.active);
                gfx.fill(Rect::new(r.x, r.y + 6.0, 2.0, r.h - 12.0), t.accent);
            } else if hovered(r) {
                gfx.fill(r, t.hover);
            }
            gfx.icon(*icon, Rect::new(r.x + 10.0, r.y + 6.0, 14.0, 14.0), t.text_muted, 1.0);
            gfx.text(label, Font::Ui, Rect::new(r.x + 32.0, r.y, r.w - 36.0, r.h), if here { t.text } else { t.text_muted }, Align::Left);
            hits.push((r, Target::PickerPlace(k)));
            py += 28.0;
        }

        // File list with column headers.
        let list_x = x0 + PLACES_W + 8.0;
        let list_w = (x0 + w - list_x).max(160.0);
        let size_w = 90.0;
        let date_w = if list_w > 520.0 { 150.0 } else { 0.0 };
        let name_w = list_w - size_w - date_w - 16.0;
        gfx.sketch_rect(Rect::new(list_x, y, list_w, body_h), t.border_strong, 1.0, 65);
        let head = Rect::new(list_x + 1.0, y + 1.0, list_w - 2.0, 26.0);
        gfx.fill(head, t.hover);
        gfx.text("Name", Font::UiSmall, Rect::new(head.x + 36.0, head.y, name_w, head.h), t.text_dim, Align::Left);
        if date_w > 0.0 {
            gfx.text("Modified", Font::UiSmall, Rect::new(head.x + name_w, head.y, date_w, head.h), t.text_dim, Align::Left);
        }
        gfx.text("Size", Font::UiSmall, Rect::new(head.right() - size_w - 10.0, head.y, size_w, head.h), t.text_dim, Align::Right);
        let rows_top = y + 28.0;
        let rows_h = body_h - 30.0;
        let n = p.shown.len();
        // Keep the selection in view.
        let sel_y = p.selected as f32 * ROW_H;
        if sel_y < p.scroll {
            p.scroll = sel_y;
        } else if sel_y + ROW_H > p.scroll + rows_h {
            p.scroll = sel_y + ROW_H - rows_h;
        }
        p.scroll = p.scroll.clamp(0.0, (n as f32 * ROW_H - rows_h).max(0.0));
        gfx.push_clip(Rect::new(list_x, rows_top, list_w, rows_h));
        for (row, idx) in p.shown.iter().enumerate() {
            let ry = rows_top + row as f32 * ROW_H - p.scroll;
            if ry + ROW_H < rows_top || ry > rows_top + rows_h {
                continue;
            }
            let e = &p.all[*idx];
            let r = Rect::new(list_x + 2.0, ry, list_w - 4.0, ROW_H);
            let sel = row == p.selected;
            if sel {
                gfx.fill(r, t.active);
                gfx.fill(Rect::new(r.x, r.y + 7.0, 2.0, r.h - 14.0), t.accent);
            } else if hovered(r) {
                gfx.fill(r, t.hover);
            }
            let icon = if e.is_dir { Icon::Folder } else { Icon::File };
            gfx.icon(icon, Rect::new(r.x + 12.0, r.y + 7.0, 14.0, 14.0), if e.is_dir { t.text_muted } else { t.text_dim }, 1.0);
            gfx.text(&e.name, Font::Ui, Rect::new(r.x + 34.0, r.y, name_w - 20.0, r.h), if sel { t.text } else if e.is_dir { t.text } else { t.text_muted }, Align::Left);
            if date_w > 0.0 {
                if let Some(m) = e.modified {
                    gfx.text(&fmt_time(m), Font::UiSmall, Rect::new(r.x + name_w, r.y, date_w, r.h), t.text_dim, Align::Left);
                }
            }
            if !e.is_dir {
                gfx.text(&fmt_size(e.size), Font::UiSmall, Rect::new(r.right() - size_w - 8.0, r.y, size_w, r.h), t.text_dim, Align::Right);
            }
            hits.push((r, Target::PickerRow(row)));
        }
        gfx.pop_clip();
        if n == 0 {
            gfx.text(if p.input.is_empty() { "Empty folder" } else { "No matches" }, Font::Ui, Rect::new(list_x + 36.0, rows_top + 6.0, 240.0, 24.0), t.text_dim, Align::Left);
        }
        let hint = match p.mode {
            PickMode::SaveAs(..) => "Enter save · Backspace up (empty name) · Esc cancel",
            PickMode::Folder => "Enter open folder · Select folder picks the current one · Esc cancel",
            PickMode::Open => "Enter open · Backspace up · type to filter or paste a path · Esc cancel",
        };
        gfx.text(hint, Font::UiSmall, Rect::new(x0, y + body_h + 6.0, w, 18.0), t.text_dim, Align::Left);
        self.hits.extend(hits);
    }
}
