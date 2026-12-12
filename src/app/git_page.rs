//! Source control page (Ctrl+Shift+G, or the branch chip in the footer):
//! opens in place of the text like the file picker.
//!
//! Left: Staged / Changes lists and the commit box. Right: the selected
//! file's diff, or recent commits. Top: branch (switch / create), ahead /
//! behind, pull, push. Keys: ↑↓ select, Space stage / unstage, Enter
//! open the file, type to write the message, Ctrl+Enter commit, Esc back.

use std::path::PathBuf;

use windows::Win32::UI::Input::KeyboardAndMouse::*;

use super::git::{self, Commit, DiffLine, Entry, Job, LineKind, Reply, Status};
use super::*;
use crate::gfx::{Align, Color, Font, Icon};
use crate::platform::window::{Host, Mods};

const ROW_H: f32 = 26.0;
const LEFT_W: f32 = 340.0;

#[derive(Clone, Copy, PartialEq)]
enum PageFocus {
    List,
    Message,
    Branch,
}

pub struct GitPage {
    pub root: PathBuf,
    worker: git::Worker,
    status: Option<Status>,
    error: Option<String>,
    branches: Vec<String>,
    log: Vec<Commit>,
    /// Index into `rows()`.
    selected: usize,
    diff: Option<(String, bool, Vec<DiffLine>)>,
    diff_scroll: f32,
    list_scroll: f32,
    message: TextInput,
    branch_filter: TextInput,
    focus: PageFocus,
    branch_open: bool,
    /// Running command label ("Pushing…").
    busy: Option<String>,
    /// Last result line.
    note: Option<(bool, String)>,
}

impl GitPage {
    /// Staged entries first, then unstaged (an entry can be in both).
    fn rows(&self) -> Vec<(bool, &Entry)> {
        let Some(st) = &self.status else { return Vec::new() };
        let staged = st.entries.iter().filter(|e| e.staged()).map(|e| (true, e));
        let changes = st.entries.iter().filter(|e| e.unstaged()).map(|e| (false, e));
        staged.chain(changes).collect()
    }

    fn staged_count(&self) -> usize {
        self.status.as_ref().map(|s| s.entries.iter().filter(|e| e.staged()).count()).unwrap_or(0)
    }

    fn request_diff(&mut self) {
        let row = self.rows().get(self.selected).map(|(s, e)| (*s, e.path.clone(), e.untracked()));
        if let Some((staged, path, untracked)) = row {
            if self.diff.as_ref().map(|d| (d.0.as_str(), d.1)) != Some((path.as_str(), staged)) {
                self.diff_scroll = 0.0;
            }
            self.worker.send(Job::Diff { path, staged, untracked });
        } else {
            self.diff = None;
        }
    }

    fn run(&mut self, label: &str, args: &[&str], stdin: Option<String>) {
        self.busy = Some(label.to_string());
        self.worker.send(Job::Run { args: args.iter().map(|s| s.to_string()).collect(), stdin, label: label.to_string() });
    }

    fn toggle_stage(&mut self, idx: usize) {
        let Some((staged, e)) = self.rows().get(idx).map(|(s, e)| (*s, (*e).clone())) else { return };
        if staged {
            self.run("Unstaging", &["restore", "--staged", "--", &e.path], None);
        } else {
            self.run("Staging", &["add", "--", &e.path], None);
        }
    }
}

fn status_color(t: &Theme, c: char) -> Color {
    match c {
        'A' | '?' => t.git_added,
        'D' => t.git_deleted,
        'U' => t.danger,
        _ => t.git_modified,
    }
}

impl App {
    pub(super) fn open_git(&mut self) {
        let start = self.doc().path.clone().or_else(|| self.folder.as_ref().map(|f| f.root.clone()));
        let Some(root) = start.as_deref().and_then(git::find_repo) else {
            self.set_status("Not inside a git repository".into());
            return;
        };
        let worker = git::Worker::new(root.clone(), self.bg_tx.clone(), self.waker);
        worker.send(Job::Refresh);
        self.git = Some(GitPage {
            root,
            worker,
            status: None,
            error: None,
            branches: Vec::new(),
            log: Vec::new(),
            selected: 0,
            diff: None,
            diff_scroll: 0.0,
            list_scroll: 0.0,
            message: TextInput::new("Commit message   (Ctrl+Enter to commit)"),
            branch_filter: TextInput::new("Switch to or create a branch"),
            focus: PageFocus::List,
            branch_open: false,
            busy: None,
            note: None,
        });
        self.focus = Focus::Git;
        self.picker = None;
        self.close_bar();
        self.menu = None;
        self.rail_open = false;
    }

    pub(super) fn close_git(&mut self) {
        self.git = None;
        if self.focus == Focus::Git {
            self.focus = Focus::Editor;
        }
    }

    /// A reply from the page's worker.
    pub(super) fn git_reply(&mut self, reply: Reply) {
        let Some(page) = &mut self.git else { return };
        match reply {
            Reply::Snapshot { root, status, branches, log } => {
                if root != page.root {
                    return;
                }
                match status {
                    Ok(st) => {
                        page.status = Some(st);
                        page.error = None;
                    }
                    Err(e) => page.error = Some(e),
                }
                page.branches = branches;
                page.log = log;
                let n = page.rows().len();
                page.selected = page.selected.min(n.saturating_sub(1));
                if page.diff.is_some() || n > 0 {
                    page.request_diff();
                }
            }
            Reply::Diff { path, staged, lines } => page.diff = Some((path, staged, lines)),
            Reply::Done { label, result } => {
                page.busy = None;
                match result {
                    Ok(out) => {
                        let first = out.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
                        if label == "Committing" {
                            page.message.set("");
                            page.diff = None;
                        }
                        let done = match label.as_str() {
                            "Committing" => "Committed",
                            "Pushing" => "Pushed",
                            "Pulling" => "Pulled",
                            "Switching" => "Switched branch",
                            _ => "",
                        };
                        if !done.is_empty() {
                            page.note = Some((true, if first.is_empty() { done.to_string() } else { format!("{done} · {first}") }));
                        }
                    }
                    Err(e) => page.note = Some((false, e.lines().last().unwrap_or("Failed").to_string())),
                }
                page.worker.send(Job::Refresh);
                // HEAD or files may have moved: markers and open files follow.
                if matches!(label.as_str(), "Committing" | "Pulling" | "Switching") {
                    for d in &mut self.docs {
                        d.git_requested = false;
                    }
                    self.check_external_changes();
                }
            }
        }
    }

    pub(super) fn git_key(&mut self, host: &mut Host, k: VIRTUAL_KEY, mods: Mods) -> bool {
        let Some(page) = &mut self.git else { return false };
        // Branch dropdown.
        if page.branch_open {
            match k {
                VK_ESCAPE => page.branch_open = false,
                VK_RETURN => {
                    // Enter: the first matching branch, else create it.
                    let want = page.branch_filter.text().trim().to_string();
                    page.branch_open = false;
                    if !want.is_empty() {
                        let pick = page.branches.iter().find(|b| b.to_lowercase().contains(&want.to_lowercase())).cloned();
                        match pick {
                            Some(b) => page.run("Switching", &["switch", &b], None),
                            None => page.run("Switching", &["switch", "-c", &want], None),
                        }
                    }
                }
                _ => {
                    let _ = page.branch_filter.key(self.hwnd, k.0, mods);
                }
            }
            return true;
        }
        if page.focus == PageFocus::Message {
            match k {
                VK_RETURN if mods.ctrl => self.git_commit(),
                VK_ESCAPE => page.focus = PageFocus::List,
                _ => {
                    let _ = page.message.key(self.hwnd, k.0, mods);
                }
            }
            self.bump_caret(host);
            return true;
        }
        let n = page.rows().len();
        match k {
            VK_ESCAPE => self.close_git(),
            VK_DOWN => {
                page.selected = (page.selected + 1).min(n.saturating_sub(1));
                page.request_diff();
            }
            VK_UP => {
                page.selected = page.selected.saturating_sub(1);
                page.request_diff();
            }
            VK_SPACE => {
                let i = page.selected;
                page.toggle_stage(i);
            }
            VK_RETURN if mods.ctrl => self.git_commit(),
            VK_RETURN => {
                let path = page.rows().get(page.selected).map(|(_, e)| page.root.join(&e.path));
                if let Some(p) = path.filter(|p| p.is_file()) {
                    self.close_git();
                    self.open_path(&p);
                }
            }
            VK_TAB => page.focus = PageFocus::Message,
            _ => return false,
        }
        true
    }

    /// Typing anywhere on the page writes the commit message.
    pub(super) fn git_char(&mut self, c: char) {
        let Some(page) = &mut self.git else { return };
        if page.branch_open {
            page.branch_filter.char(c);
            return;
        }
        if page.focus == PageFocus::List && c == ' ' {
            return; // handled as a key (stage toggle)
        }
        page.focus = PageFocus::Message;
        page.message.char(c);
    }

    fn git_commit(&mut self) {
        let Some(page) = &mut self.git else { return };
        let msg = page.message.text();
        if msg.trim().is_empty() {
            page.focus = PageFocus::Message;
            page.note = Some((false, "Write a commit message first".into()));
            return;
        }
        // Nothing staged: commit everything, new files included (`-a`
        // alone would skip untracked files). The worker runs these in order.
        if page.staged_count() == 0 {
            page.run("Staging", &["add", "-A"], None);
        }
        page.run("Committing", &["commit", "-F", "-"], Some(msg));
    }

    pub(super) fn git_click(&mut self, target: Target, x: f32, clicks: u32, shift: bool) {
        let Some(page) = &mut self.git else { return };
        if !matches!(target, Target::GitBranch | Target::GitBranchItem(_) | Target::GitBranchCreate | Target::GitBranchInput) {
            page.branch_open = false;
        }
        match target {
            Target::GitRow(i) => {
                page.selected = i;
                page.focus = PageFocus::List;
                page.request_diff();
                if clicks >= 2 {
                    let path = page.rows().get(i).map(|(_, e)| page.root.join(&e.path));
                    if let Some(p) = path.filter(|p| p.is_file()) {
                        self.close_git();
                        self.open_path(&p);
                    }
                }
            }
            Target::GitStage(i) => page.toggle_stage(i),
            Target::GitStageAll(staged) => {
                if staged {
                    page.run("Unstaging", &["restore", "--staged", "--", "."], None);
                } else {
                    page.run("Staging", &["add", "-A"], None);
                }
            }
            Target::GitMessage => {
                page.focus = PageFocus::Message;
                page.message.click(x, shift, clicks);
            }
            Target::GitCommit => self.git_commit(),
            Target::GitPull => page.run("Pulling", &["pull", "--ff-only"], None),
            Target::GitPush => {
                let has_upstream = page.status.as_ref().and_then(|s| s.upstream.as_ref()).is_some();
                if has_upstream {
                    page.run("Pushing", &["push"], None);
                } else {
                    page.run("Pushing", &["push", "-u", "origin", "HEAD"], None);
                }
            }
            Target::GitRefresh => {
                page.note = None;
                page.worker.send(Job::Refresh);
            }
            Target::GitBranch => {
                page.branch_open = !page.branch_open;
                page.branch_filter.set("");
                page.focus = PageFocus::Branch;
            }
            Target::GitBranchInput => page.branch_filter.click(x, shift, clicks),
            Target::GitBranchItem(i) => {
                if let Some(b) = page.branches.get(i).cloned() {
                    page.branch_open = false;
                    page.run("Switching", &["switch", &b], None);
                }
            }
            Target::GitBranchCreate => {
                let name = page.branch_filter.text().trim().to_string();
                page.branch_open = false;
                if !name.is_empty() {
                    page.run("Switching", &["switch", "-c", &name], None);
                }
            }
            Target::GitOpenFile => {
                let path = page.diff.as_ref().map(|d| page.root.join(&d.0));
                if let Some(p) = path.filter(|p| p.is_file()) {
                    self.close_git();
                    self.open_path(&p);
                }
            }
            Target::GitClose => self.close_git(),
            _ => {}
        }
    }

    pub(super) fn git_wheel(&mut self, target: Option<Target>, dy: f32) {
        let Some(page) = &mut self.git else { return };
        match target {
            Some(Target::GitRow(_) | Target::GitStage(_)) => page.list_scroll = (page.list_scroll - dy * 3.0 * ROW_H).max(0.0),
            _ => page.diff_scroll = (page.diff_scroll - dy * 3.0 * self.gfx.line_h).max(0.0),
        }
    }

    pub(super) fn paint_git(&mut self, area: Rect) {
        let Some(mut page) = self.git.take() else { return };
        let t = self.theme.clone();
        let (focused, caret) = (self.focused && self.focus == Focus::Git, self.caret_on);
        self.gfx.fill(Rect::new(area.x, 0.0, area.w, self.size.1), t.editor_bg);
        self.hits.push((area, Target::GitPage));
        let x0 = area.x + 24.0;
        let w = area.w - 48.0;
        let y = area.y + 8.0;

        // --- top row: title, branch, ahead / behind, actions
        let title = "Source control";
        let tw = self.gfx.measure(title, Font::UiStrong) + 40.0;
        let tr = Rect::new(x0, y, tw, 26.0);
        self.gfx.sketch_rect(tr, t.accent.alpha(0.6), 1.0, 71);
        self.gfx.icon(Icon::Branch, Rect::new(tr.x + 9.0, tr.y + 6.0, 14.0, 14.0), t.accent, 1.0);
        self.gfx.text(title, Font::UiStrong, Rect::new(tr.x + 28.0, tr.y, tw - 30.0, 26.0), t.text, Align::Left);
        let mut cx = tr.right() + 10.0;
        let branch = page.status.as_ref().map(|s| s.branch.clone()).unwrap_or_else(|| "…".into());
        let bw = self.gfx.measure(&branch, Font::Ui) + 48.0;
        let br = Rect::new(cx, y, bw, 26.0);
        let hot = self.hovered(br) || page.branch_open;
        self.gfx.fill(br, if hot { t.hover } else { t.editor_bg });
        self.gfx.sketch_rect(br, if hot { t.text_muted } else { t.border_strong }, 1.0, 72);
        self.gfx.icon(Icon::Branch, Rect::new(br.x + 8.0, br.y + 6.0, 14.0, 14.0), t.text_muted, 1.0);
        self.gfx.text(&branch, Font::Ui, Rect::new(br.x + 28.0, br.y, bw - 44.0, 26.0), t.text, Align::Left);
        self.gfx.icon(Icon::ChevronDown, Rect::new(br.right() - 16.0, br.y + 9.0, 8.0, 8.0), t.text_dim, 1.0);
        self.hits.push((br, Target::GitBranch));
        cx = br.right() + 8.0;
        if let Some(st) = &page.status {
            if st.upstream.is_some() && (st.ahead > 0 || st.behind > 0) {
                let label = format!("↑{} ↓{}", st.ahead, st.behind);
                let lw = self.gfx.measure(&label, Font::UiSmall) + 16.0;
                let r = Rect::new(cx, y, lw, 26.0);
                self.gfx.sketch_rect(r, t.border_strong, 1.0, 73);
                self.gfx.text(&label, Font::UiSmall, r, t.text_muted, Align::Center);
                cx = r.right() + 8.0;
            } else if st.upstream.is_none() && !st.branch.is_empty() {
                self.gfx.text("not published", Font::UiSmall, Rect::new(cx + 4.0, y, 100.0, 26.0), t.text_dim, Align::Left);
                cx += 104.0;
            }
        }
        let _ = cx;
        let mut rx = x0 + w;
        for (label, target, icon) in [("Close", Target::GitClose, Icon::Close), ("Push", Target::GitPush, Icon::ArrowUp), ("Pull", Target::GitPull, Icon::ArrowDown), ("Refresh", Target::GitRefresh, Icon::Replace)] {
            let lw = self.gfx.measure(label, Font::Ui) + 40.0;
            rx -= lw;
            let r = Rect::new(rx, y, lw, 26.0);
            let hot = self.hovered(r);
            self.gfx.fill(r, if hot { t.hover } else { t.editor_bg });
            self.gfx.sketch_rect(r, if hot { t.text_muted } else { t.border_strong }, 1.0, rx as u32);
            self.gfx.icon(icon, Rect::new(r.x + 9.0, r.y + 7.0, 12.0, 12.0), t.text_muted, 1.0);
            self.gfx.text(label, Font::Ui, Rect::new(r.x + 26.0, r.y, lw - 30.0, 26.0), t.text_muted, Align::Left);
            self.hits.push((r, target));
            rx -= 8.0;
        }
        if let Some(busy) = &page.busy {
            let label = format!("{busy}…");
            let lw = self.gfx.measure(&label, Font::UiSmall) + 8.0;
            self.gfx.text(&label, Font::UiSmall, Rect::new(rx - lw - 4.0, y, lw, 26.0), t.accent, Align::Right);
        }

        let body_y = y + 40.0;
        let body_h = (area.bottom() - body_y - 30.0).max(120.0);
        if let Some(err) = page.error.clone() {
            self.gfx.text(&err, Font::Ui, Rect::new(x0, body_y, w, 24.0), t.danger, Align::Left);
        }

        // --- left column: lists + commit box
        let commit_h = 74.0;
        let list_r = Rect::new(x0, body_y, LEFT_W, body_h - commit_h - 10.0);
        let rows: Vec<(bool, Entry)> = page.rows().into_iter().map(|(s, e)| (s, e.clone())).collect();
        let staged_n = rows.iter().filter(|r| r.0).count();
        let changes_n = rows.len() - staged_n;
        // Content height: two section headers + rows.
        let content_h = 2.0 * 30.0 + rows.len() as f32 * ROW_H;
        page.list_scroll = page.list_scroll.clamp(0.0, (content_h - list_r.h).max(0.0));
        self.gfx.push_clip(list_r);
        let mut ly = list_r.y - page.list_scroll;
        for (section, count, staged) in [("STAGED", staged_n, true), ("CHANGES", changes_n, false)] {
            let sr = Rect::new(list_r.x, ly + 3.0, list_r.w - 4.0, 24.0);
            self.gfx.sketch_rect(sr, t.border_strong, 1.0, if staged { 74 } else { 75 });
            self.gfx.text(&format!("{section}  {count}"), Font::UiSmall, Rect::new(sr.x + 10.0, sr.y, 160.0, sr.h), t.text_muted, Align::Left);
            if count > 0 {
                let b = Rect::new(sr.right() - 22.0, sr.y + 3.0, 18.0, 18.0);
                let bh = self.hovered(b);
                if bh {
                    self.gfx.fill(b, t.active);
                }
                self.gfx.text(if staged { "−" } else { "+" }, Font::UiStrong, b, if bh { t.text } else { t.text_muted }, Align::Center);
                self.hits.push((b, Target::GitStageAll(staged)));
            }
            ly += 30.0;
            for (i, (s, e)) in rows.iter().enumerate().filter(|(_, r)| r.0 == staged) {
                let r = Rect::new(list_r.x, ly, list_r.w - 4.0, ROW_H);
                ly += ROW_H;
                if r.bottom() < list_r.y || r.y > list_r.bottom() {
                    continue;
                }
                let sel = i == page.selected;
                let hot = self.hovered(r);
                if sel {
                    self.gfx.fill(r, t.active);
                    self.gfx.fill(Rect::new(r.x, r.y + 6.0, 2.0, r.h - 12.0), t.accent);
                } else if hot {
                    self.gfx.fill(r, t.hover);
                }
                let code = if *s { e.x } else if e.untracked() { 'U' } else { e.y };
                let code_c = if *s { e.x } else if e.untracked() { '?' } else { e.y };
                self.gfx.text(&code.to_string(), Font::Mono, Rect::new(r.x + 8.0, r.y, 14.0, r.h), status_color(&t, code_c), Align::Center);
                let (dir, name) = match e.path.rsplit_once('/') {
                    Some((d, n)) => (d.to_string(), n.to_string()),
                    None => (String::new(), e.path.clone()),
                };
                let nw = self.gfx.measure(&name, Font::Ui);
                self.gfx.text(&name, Font::Ui, Rect::new(r.x + 30.0, r.y, r.w - 70.0, r.h), if sel || hot { t.text } else { t.text_muted }, Align::Left);
                if !dir.is_empty() {
                    let dx = r.x + 30.0 + nw + 8.0;
                    self.gfx.text(&dir, Font::UiSmall, Rect::new(dx, r.y, (r.right() - 30.0 - dx).max(0.0), r.h), t.text_dim, Align::Left);
                }
                self.hits.push((r, Target::GitRow(i)));
                if hot || sel {
                    let b = Rect::new(r.right() - 24.0, r.y + 4.0, 18.0, 18.0);
                    let bh = self.hovered(b);
                    if bh {
                        self.gfx.fill(b, t.hover);
                    }
                    self.gfx.text(if *s { "−" } else { "+" }, Font::UiStrong, b, if bh { t.text } else { t.text_muted }, Align::Center);
                    self.hits.push((b, Target::GitStage(i)));
                }
            }
        }
        if rows.is_empty() && page.status.is_some() {
            self.gfx.text("Nothing to commit, working tree clean", Font::UiSmall, Rect::new(list_r.x + 10.0, list_r.y + 64.0, list_r.w, 20.0), t.text_dim, Align::Left);
        }
        self.gfx.pop_clip();

        // Commit box.
        let cy = list_r.bottom() + 10.0;
        let msg_r = Rect::new(x0, cy, LEFT_W - 4.0, 30.0);
        let msg_focus = focused && page.focus == PageFocus::Message;
        self.gfx.fill(msg_r, t.editor_bg);
        self.gfx.sketch_rect(msg_r, if msg_focus { t.accent.alpha(0.7) } else { t.border_strong }, 1.0, 76);
        page.message.paint_plain(&self.gfx, &t, msg_r.inset(10.0, 0.0), msg_focus, caret);
        self.hits.push((msg_r, Target::GitMessage));
        let label = if staged_n > 0 { format!("Commit {staged_n} staged") } else { "Commit all changes".to_string() };
        let cr = Rect::new(x0, cy + 38.0, LEFT_W - 4.0, 28.0);
        let can = !rows.is_empty() && page.busy.is_none();
        let hot = can && self.hovered(cr);
        self.gfx.fill(cr, if can { if hot { t.accent } else { t.accent.alpha(0.85) } } else { t.hover });
        self.gfx.text(&label, Font::UiStrong, cr, if can { t.accent_text } else { t.text_dim }, Align::Center);
        if can {
            self.hits.push((cr, Target::GitCommit));
        }

        // --- right: diff or recent commits
        let rx0 = x0 + LEFT_W + 16.0;
        let rr = Rect::new(rx0, body_y, (x0 + w - rx0).max(200.0), body_h);
        self.gfx.sketch_rect(rr, t.border_strong, 1.0, 77);
        match &page.diff {
            Some((path, staged, lines)) => {
                let head = Rect::new(rr.x + 1.0, rr.y + 1.0, rr.w - 2.0, 28.0);
                self.gfx.fill(head, t.hover);
                self.gfx.text(path, Font::UiStrong, Rect::new(head.x + 12.0, head.y, head.w - 200.0, head.h), t.text, Align::Left);
                let tag = if *staged { "staged" } else { "working tree" };
                let ow = self.gfx.measure("Open file", Font::UiSmall) + 20.0;
                let ob = Rect::new(head.right() - ow - 6.0, head.y + 4.0, ow, 20.0);
                let oh = self.hovered(ob);
                self.gfx.sketch_rect(ob, if oh { t.text_muted } else { t.border_strong }, 1.0, 78);
                self.gfx.text("Open file", Font::UiSmall, ob, if oh { t.text } else { t.text_muted }, Align::Center);
                self.hits.push((ob, Target::GitOpenFile));
                self.gfx.text(tag, Font::UiSmall, Rect::new(ob.x - 110.0, head.y, 100.0, head.h), t.text_dim, Align::Right);
                let body = Rect::new(rr.x + 1.0, head.bottom(), rr.w - 2.0, rr.h - 30.0);
                self.paint_diff_lines(lines, body, &mut page.diff_scroll);
                self.hits.push((body, Target::GitDiff));
            }
            None => {
                self.gfx.text("Recent commits", Font::UiStrong, Rect::new(rr.x + 14.0, rr.y + 6.0, 200.0, 24.0), t.text_muted, Align::Left);
                let mut yy = rr.y + 36.0;
                for c in &page.log {
                    if yy + 24.0 > rr.bottom() {
                        break;
                    }
                    self.gfx.text(&c.hash, Font::Mono, Rect::new(rr.x + 14.0, yy, 70.0, 24.0), t.accent, Align::Left);
                    let ww = self.gfx.measure(&c.when, Font::UiSmall) + 12.0;
                    self.gfx.text(&c.subject, Font::Ui, Rect::new(rr.x + 90.0, yy, rr.w - 104.0 - ww, 24.0), t.text, Align::Left);
                    self.gfx.text(&c.when, Font::UiSmall, Rect::new(rr.right() - ww - 10.0, yy, ww, 24.0), t.text_dim, Align::Right);
                    yy += 26.0;
                }
                if page.log.is_empty() {
                    self.gfx.text("No commits yet", Font::UiSmall, Rect::new(rr.x + 14.0, yy, 200.0, 24.0), t.text_dim, Align::Left);
                }
            }
        }

        // Result line under everything.
        if let Some((ok, note)) = &page.note {
            self.gfx.text(note, Font::UiSmall, Rect::new(x0, body_y + body_h + 6.0, w, 18.0), if *ok { t.text_muted } else { t.danger }, Align::Left);
        } else {
            self.gfx.text("↑↓ select · Space stage · Enter open · type to write the message · Ctrl+Enter commit · Esc close", Font::UiSmall, Rect::new(x0, body_y + body_h + 6.0, w, 18.0), t.text_dim, Align::Left);
        }

        // Branch dropdown on top.
        if page.branch_open {
            let filter = page.branch_filter.text().trim().to_lowercase();
            let matches: Vec<(usize, String)> = page.branches.iter().enumerate().filter(|(_, b)| filter.is_empty() || b.to_lowercase().contains(&filter)).map(|(i, b)| (i, b.clone())).take(12).collect();
            let exact = page.branches.iter().any(|b| b.to_lowercase() == filter);
            let n = matches.len() + usize::from(!filter.is_empty() && !exact);
            let panel = Rect::new(br.x, br.bottom() + 4.0, 300.0, 44.0 + n as f32 * ROW_H + 6.0);
            self.gfx.fill(Rect::new(panel.x + 2.0, panel.y + 3.0, panel.w, panel.h), t.shadow);
            self.gfx.fill(panel, t.overlay_bg);
            self.gfx.sketch_rect(panel, t.border_strong, 1.0, 79);
            let ir = Rect::new(panel.x + 8.0, panel.y + 8.0, panel.w - 16.0, 28.0);
            self.gfx.sketch_rect(ir, t.accent.alpha(0.6), 1.0, 80);
            page.branch_filter.paint_plain(&self.gfx, &t, ir.inset(8.0, 0.0), focused, caret);
            self.hits.push((ir, Target::GitBranchInput));
            let mut yy = ir.bottom() + 6.0;
            let current = page.status.as_ref().map(|s| s.branch.clone()).unwrap_or_default();
            for (i, b) in &matches {
                let r = Rect::new(panel.x + 4.0, yy, panel.w - 8.0, ROW_H);
                if self.hovered(r) {
                    self.gfx.fill(r, t.hover);
                }
                self.gfx.icon(Icon::Branch, Rect::new(r.x + 8.0, r.y + 6.0, 13.0, 13.0), if *b == current { t.accent } else { t.text_dim }, 1.0);
                self.gfx.text(b, Font::Ui, Rect::new(r.x + 30.0, r.y, r.w - 36.0, r.h), if *b == current { t.text } else { t.text_muted }, Align::Left);
                self.hits.push((r, Target::GitBranchItem(*i)));
                yy += ROW_H;
            }
            if !filter.is_empty() && !exact {
                let r = Rect::new(panel.x + 4.0, yy, panel.w - 8.0, ROW_H);
                if self.hovered(r) {
                    self.gfx.fill(r, t.hover);
                }
                self.gfx.icon(Icon::Plus, Rect::new(r.x + 8.0, r.y + 7.0, 12.0, 12.0), t.accent, 1.0);
                self.gfx.text(&format!("Create branch “{}”", page.branch_filter.text().trim()), Font::Ui, Rect::new(r.x + 30.0, r.y, r.w - 36.0, r.h), t.text, Align::Left);
                self.hits.push((r, Target::GitBranchCreate));
            }
            self.hits.push((panel, Target::GitPage));
        }
        self.git = Some(page);
    }

    /// Unified diff lines with old / new line numbers (git page and agent
    /// edit review).
    pub(super) fn paint_diff_lines(&mut self, lines: &[DiffLine], body: Rect, scroll: &mut f32) {
        let t = self.theme.clone();
        let lh = self.gfx.line_h;
        *scroll = scroll.clamp(0.0, (lines.len() as f32 * lh - body.h + 8.0).max(0.0));
        let num_w = self.gfx.adv * 5.0;
        self.gfx.push_clip(body);
        let first = (*scroll / lh) as usize;
        for (k, l) in lines.iter().enumerate().skip(first) {
            let ly = body.y + 4.0 + k as f32 * lh - *scroll;
            if ly > body.bottom() {
                break;
            }
            let row = Rect::new(body.x, ly, body.w, lh);
            let (bg, ink) = match l.kind {
                LineKind::Added => (Some(t.git_added.alpha(0.14)), t.editor_fg),
                LineKind::Removed => (Some(t.git_deleted.alpha(0.14)), t.editor_fg),
                LineKind::Hunk => (Some(t.hover), t.text_dim),
                LineKind::Context => (None, t.text_muted),
            };
            if let Some(bg) = bg {
                self.gfx.fill(row, bg);
            }
            if l.kind != LineKind::Hunk {
                let n = |v: Option<usize>| v.map(|x| x.to_string()).unwrap_or_default();
                self.gfx.text(&n(l.old), Font::Mono, Rect::new(row.x + 4.0, ly, num_w, lh), t.line_number, Align::Right);
                self.gfx.text(&n(l.new), Font::Mono, Rect::new(row.x + 8.0 + num_w, ly, num_w, lh), t.line_number, Align::Right);
                let sign = match l.kind {
                    LineKind::Added => "+",
                    LineKind::Removed => "−",
                    _ => " ",
                };
                let sc = if l.kind == LineKind::Added { t.git_added } else { t.git_deleted };
                self.gfx.text(sign, Font::Mono, Rect::new(row.x + 16.0 + 2.0 * num_w, ly, self.gfx.adv, lh), sc, Align::Left);
            }
            let tx = row.x + 20.0 + 2.0 * num_w + self.gfx.adv;
            let text: String = l.text.replace('\t', "    ");
            self.gfx.text(&text, Font::Mono, Rect::new(tx, ly, row.right() - tx - 4.0, lh), ink, Align::Left);
        }
        if lines.is_empty() {
            self.gfx.text("No textual changes", Font::UiSmall, Rect::new(body.x + 14.0, body.y + 10.0, 300.0, 20.0), t.text_dim, Align::Left);
        }
        self.gfx.pop_clip();
    }
}
