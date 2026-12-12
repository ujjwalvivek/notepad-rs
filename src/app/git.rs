//! Lite git: runs the installed `git.exe` (no bundled git library; your
//! credential manager handles push / pull). Repository commands go
//! through one worker thread, in order, so they never race on the index;
//! results come back on the app's background channel.
//!
//! Finding the repository and the branch name reads `.git` directly, so
//! the footer's branch chip costs no process.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;

use crate::platform::window::Waker;
use crate::text::diff;

use super::Bg;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The repository containing `path` (walks up looking for `.git`).
pub fn find_repo(path: &Path) -> Option<PathBuf> {
    let mut dir = if path.is_dir() { path } else { path.parent()? };
    loop {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        dir = dir.parent()?;
    }
}

/// The git directory (`.git`, or where a worktree's `.git` file points).
fn git_dir(root: &Path) -> Option<PathBuf> {
    let dot = root.join(".git");
    if dot.is_dir() {
        return Some(dot);
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let target = text.trim().strip_prefix("gitdir:")?.trim();
    let p = PathBuf::from(target);
    Some(if p.is_absolute() { p } else { root.join(p) })
}

/// Current branch (or a short commit id when detached), from `HEAD`.
pub fn branch_name(root: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir(root)?.join("HEAD")).ok()?;
    let head = head.trim();
    Some(match head.strip_prefix("ref: refs/heads/") {
        Some(b) => b.to_string(),
        None => head.chars().take(7).collect(),
    })
}

/// Run git in `root`; Ok(stdout) on success, Err(stderr or stdout).
pub fn run(root: &Path, args: &[&str], stdin: Option<&str>) -> Result<String, String> {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root).args(["-c", "core.quotepath=off", "-c", "color.ui=never"]).args(args);
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn().map_err(|e| format!("Can't run git: {e}"))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let _ = pipe.write_all(text.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        Ok(stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { stdout.trim().to_string() } else { err })
    }
}

// ------------------------------------------------------------ status

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Path relative to the repository root, `/`-separated.
    pub path: String,
    /// Index (staged) status: ' ', M, A, D, R, C, U, ?
    pub x: char,
    /// Work-tree status.
    pub y: char,
}

impl Entry {
    pub fn staged(&self) -> bool {
        self.x != ' ' && self.x != '?'
    }
    pub fn unstaged(&self) -> bool {
        self.y != ' '
    }
    pub fn untracked(&self) -> bool {
        self.x == '?'
    }
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub entries: Vec<Entry>,
}

/// Parse `git status --porcelain=v1 -z --branch`.
pub fn parse_status(out: &str) -> Status {
    let mut st = Status::default();
    let mut recs = out.split('\0').filter(|r| !r.is_empty());
    while let Some(rec) = recs.next() {
        if let Some(head) = rec.strip_prefix("## ") {
            // "main...origin/main [ahead 1, behind 2]" | "No commits yet on main" | "HEAD (no branch)"
            let (names, counts) = match head.find(" [") {
                Some(i) => (&head[..i], &head[i + 2..head.len().saturating_sub(1)]),
                None => (head, ""),
            };
            let names = names.trim_start_matches("No commits yet on ").trim_start_matches("Initial commit on ");
            match names.split_once("...") {
                Some((b, u)) => {
                    st.branch = b.to_string();
                    st.upstream = Some(u.to_string());
                }
                None => st.branch = names.to_string(),
            }
            for part in counts.split(", ") {
                if let Some(n) = part.strip_prefix("ahead ") {
                    st.ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = part.strip_prefix("behind ") {
                    st.behind = n.parse().unwrap_or(0);
                }
            }
            continue;
        }
        if rec.len() < 4 {
            continue;
        }
        let mut cs = rec.chars();
        let (x, y) = (cs.next().unwrap_or(' '), cs.next().unwrap_or(' '));
        let path = rec[3..].to_string();
        // Renames / copies carry the original path as the next record.
        if x == 'R' || x == 'C' {
            recs.next();
        }
        st.entries.push(Entry { path, x, y });
    }
    st
}

#[derive(Debug, Clone)]
pub struct Commit {
    /// Full id (graph links) and short id (shown).
    pub id: String,
    pub hash: String,
    pub parents: Vec<String>,
    /// Decorations: "HEAD -> main", "origin/main", "tag: v1".
    pub refs: Vec<String>,
    pub subject: String,
    pub author: String,
    pub when: String,
}

/// How one row of the history graph is drawn: the commit's lane and the
/// line pieces around it.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphRow {
    pub col: usize,
    /// (from lane, to lane, piece)
    pub segs: Vec<(usize, usize, Seg)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seg {
    /// Top edge of the row down to the commit (a lane arriving).
    In,
    /// The commit down to the bottom edge (its parents' lanes).
    Out,
    /// A lane passing by.
    Through,
}

/// Lay commits (newest first, topological) out on lanes.
pub fn graph(commits: &[Commit]) -> Vec<GraphRow> {
    let mut lanes: Vec<Option<String>> = Vec::new();
    let mut rows = Vec::with_capacity(commits.len());
    for c in commits {
        let col = match lanes.iter().position(|l| l.as_deref() == Some(c.id.as_str())) {
            Some(i) => i,
            None => match lanes.iter().position(|l| l.is_none()) {
                Some(i) => i,
                None => {
                    lanes.push(None);
                    lanes.len() - 1
                }
            },
        };
        let mut segs = Vec::new();
        for (i, l) in lanes.iter().enumerate() {
            if let Some(h) = l {
                if *h == c.id {
                    segs.push((i, col, Seg::In));
                } else {
                    segs.push((i, i, Seg::Through));
                }
            }
        }
        for l in lanes.iter_mut() {
            if l.as_deref() == Some(c.id.as_str()) {
                *l = None;
            }
        }
        for (k, p) in c.parents.iter().enumerate() {
            // A parent some lane already waits for joins that lane.
            if let Some(j) = lanes.iter().position(|l| l.as_deref() == Some(p.as_str())) {
                segs.push((col, j, Seg::Out));
                continue;
            }
            let j = if k == 0 && lanes[col].is_none() {
                col
            } else {
                match lanes.iter().position(|l| l.is_none()) {
                    Some(j) => j,
                    None => {
                        lanes.push(None);
                        lanes.len() - 1
                    }
                }
            };
            lanes[j] = Some(p.clone());
            segs.push((col, j, Seg::Out));
        }
        while lanes.last().map(|l| l.is_none()).unwrap_or(false) {
            lanes.pop();
        }
        rows.push(GraphRow { col, segs });
    }
    rows
}

/// `git show` output: the message as plain lines, then each file's diff
/// under a file header.
pub fn parse_show(out: &str) -> Vec<DiffLine> {
    let (head, body) = match out.find("\ndiff --git ") {
        Some(i) => (&out[..i], &out[i + 1..]),
        None => (out, ""),
    };
    let mut v: Vec<DiffLine> = head.lines().map(|l| DiffLine { kind: LineKind::Context, old: None, new: None, text: l.to_string() }).collect();
    let mut file: Option<String> = None;
    let mut chunk = String::new();
    let flush = |v: &mut Vec<DiffLine>, file: &Option<String>, chunk: &str| {
        if let Some(f) = file {
            v.push(DiffLine { kind: LineKind::Hunk, old: None, new: None, text: format!("▸ {f}") });
            v.extend(parse_unified(chunk));
        }
    };
    for line in body.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush(&mut v, &file, &chunk);
            chunk.clear();
            file = rest.rsplit(" b/").next().map(str::to_string);
            continue;
        }
        chunk.push_str(line);
        chunk.push('\n');
    }
    flush(&mut v, &file, &chunk);
    v
}

// ------------------------------------------------------------ diffs

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
    Hunk,
}

#[derive(Debug, Clone)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub text: String,
}

/// Parse `git diff` unified output into display lines.
pub fn parse_unified(out: &str) -> Vec<DiffLine> {
    let mut v = Vec::new();
    let (mut o, mut n) = (0usize, 0usize);
    let mut in_hunk = false;
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix("@@") {
            // @@ -a,b +c,d @@ context
            let mut parts = rest.split_whitespace();
            let old = parts.next().unwrap_or("-0").trim_start_matches('-');
            let new = parts.next().unwrap_or("+0").trim_start_matches('+');
            o = old.split(',').next().and_then(|x| x.parse().ok()).unwrap_or(0);
            n = new.split(',').next().and_then(|x| x.parse().ok()).unwrap_or(0);
            in_hunk = true;
            v.push(DiffLine { kind: LineKind::Hunk, old: None, new: None, text: line.to_string() });
            continue;
        }
        if !in_hunk {
            continue; // file headers
        }
        match line.chars().next() {
            Some('+') => {
                v.push(DiffLine { kind: LineKind::Added, old: None, new: Some(n), text: line[1..].to_string() });
                n += 1;
            }
            Some('-') => {
                v.push(DiffLine { kind: LineKind::Removed, old: Some(o), new: None, text: line[1..].to_string() });
                o += 1;
            }
            Some('\\') => {} // "\ No newline at end of file"
            _ => {
                let text = line.get(1..).unwrap_or("").to_string();
                v.push(DiffLine { kind: LineKind::Context, old: Some(o), new: Some(n), text });
                o += 1;
                n += 1;
            }
        }
    }
    v
}

/// Diff two texts (our engine) into display lines with 3 lines of context
/// (agent edit review, untracked files).
pub fn text_diff(old: &str, new: &str) -> Vec<DiffLine> {
    let (a, b) = (diff::lines(old), diff::lines(new));
    let hunks = diff::diff_lines(&a, &b);
    let mut out = Vec::new();
    let ctx = 3;
    let mut i = 0;
    while i < hunks.len() {
        // Merge hunks whose context would touch.
        let mut j = i;
        while j + 1 < hunks.len() && hunks[j + 1].old.start <= hunks[j].old.end + 2 * ctx {
            j += 1;
        }
        let (os, ns) = (hunks[i].old.start.saturating_sub(ctx), hunks[i].new.start.saturating_sub(ctx));
        let (oe, ne) = ((hunks[j].old.end + ctx).min(a.len()), (hunks[j].new.end + ctx).min(b.len()));
        out.push(DiffLine { kind: LineKind::Hunk, old: None, new: None, text: format!("@@ -{},{} +{},{} @@", os + 1, oe - os, ns + 1, ne - ns) });
        let (mut o, mut n) = (os, ns);
        for h in &hunks[i..=j] {
            while o < h.old.start {
                out.push(DiffLine { kind: LineKind::Context, old: Some(o + 1), new: Some(n + 1), text: a[o].to_string() });
                o += 1;
                n += 1;
            }
            for k in h.old.clone() {
                out.push(DiffLine { kind: LineKind::Removed, old: Some(k + 1), new: None, text: a[k].to_string() });
            }
            for k in h.new.clone() {
                out.push(DiffLine { kind: LineKind::Added, old: None, new: Some(k + 1), text: b[k].to_string() });
            }
            o = h.old.end;
            n = h.new.end;
        }
        while o < oe && n < ne {
            out.push(DiffLine { kind: LineKind::Context, old: Some(o + 1), new: Some(n + 1), text: a[o].to_string() });
            o += 1;
            n += 1;
        }
        i = j + 1;
    }
    out
}

// ------------------------------------------------------------ worker

pub enum Job {
    /// Status + branches + recent commits.
    Refresh,
    Diff { path: String, staged: bool, untracked: bool },
    /// One commit: message + full diff.
    Show { id: String },
    /// Any command; `label` is shown while it runs and in the result.
    Run { args: Vec<String>, stdin: Option<String>, label: String },
}

pub enum Reply {
    Snapshot { root: PathBuf, status: Result<Status, String>, branches: Vec<String>, log: Vec<Commit> },
    Diff { path: String, staged: bool, lines: Vec<DiffLine> },
    Show { id: String, lines: Vec<DiffLine> },
    Done { label: String, result: Result<String, String> },
}

/// One worker per repository page.
pub struct Worker {
    tx: Sender<Job>,
}

impl Worker {
    pub fn new(root: PathBuf, bg: Sender<Bg>, waker: Waker) -> Worker {
        let (tx, rx) = channel::<Job>();
        std::thread::spawn(move || {
            for job in rx {
                let reply = match job {
                    Job::Refresh => {
                        let status = run(&root, &["status", "--porcelain=v1", "-z", "--branch", "-uall"], None).map(|o| parse_status(&o));
                        let branches = run(&root, &["branch", "--format=%(refname:short)"], None)
                            .map(|o| o.lines().map(str::to_string).collect())
                            .unwrap_or_default();
                        let log = run(&root, &["log", "--all", "--topo-order", "-n", "300", "--format=%H%x1f%P%x1f%h%x1f%s%x1f%an%x1f%ar%x1f%D"], None)
                            .map(|o| {
                                o.lines()
                                    .filter_map(|l| {
                                        let mut p = l.split('\u{1f}');
                                        Some(Commit {
                                            id: p.next()?.into(),
                                            parents: p.next()?.split_whitespace().map(str::to_string).collect(),
                                            hash: p.next()?.into(),
                                            subject: p.next()?.into(),
                                            author: p.next().unwrap_or("").into(),
                                            when: p.next().unwrap_or("").into(),
                                            refs: p.next().unwrap_or("").split(", ").filter(|r| !r.is_empty()).map(str::to_string).collect(),
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        Reply::Snapshot { root: root.clone(), status, branches, log }
                    }
                    Job::Diff { path, staged, untracked } => {
                        let lines = if untracked {
                            let text = std::fs::read(root.join(&path)).map(|b| crate::text::encoding::decode(b).0).unwrap_or_default();
                            text_diff("", &text)
                        } else {
                            let mut args = vec!["diff", "--no-ext-diff", "-U3"];
                            if staged {
                                args.push("--cached");
                            }
                            args.extend(["--", path.as_str()]);
                            run(&root, &args, None).map(|o| parse_unified(&o)).unwrap_or_default()
                        };
                        Reply::Diff { path, staged, lines }
                    }
                    Job::Show { id } => {
                        let out = run(&root, &["show", "--no-ext-diff", "--format=commit %H%nAuthor: %an <%ae>%nDate:   %ad%n%n%w(0,4,4)%B", &id], None).unwrap_or_default();
                        Reply::Show { id, lines: parse_show(&out) }
                    }
                    Job::Run { args, stdin, label } => {
                        let a: Vec<&str> = args.iter().map(String::as_str).collect();
                        Reply::Done { label, result: run(&root, &a, stdin.as_deref()) }
                    }
                };
                if bg.send(Bg::Git(reply)).is_err() {
                    break;
                }
                waker.wake();
            }
        });
        Worker { tx }
    }

    pub fn send(&self, job: Job) {
        let _ = self.tx.send(job);
    }
}

// ------------------------------------------------------------ gutter base

/// Fetch `HEAD:path` (line hashes) for change markers, off-thread.
/// Untracked files and files outside a repository get no base.
pub fn fetch_base(doc: u64, path: PathBuf, bg: Sender<Bg>, waker: Waker) {
    std::thread::spawn(move || {
        let base = (|| {
            let root = find_repo(&path)?;
            let rel = path.strip_prefix(&root).ok()?.to_string_lossy().replace('\\', "/");
            let spec = format!("HEAD:{rel}");
            let out = Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(["show", &spec])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags_no_window()
                .output()
                .ok()?;
            if !out.status.success() {
                return None;
            }
            let text = crate::text::encoding::decode(out.stdout).0;
            Some(Arc::new(diff::lines(&text).iter().map(|l| hash_line(l)).collect::<Vec<u64>>()))
        })();
        let _ = bg.send(Bg::GitBase { doc, base });
        waker.wake();
    });
}

/// Same hashing as the diff engine (line terminators ignored).
pub fn hash_line(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.trim_end_matches(['\r', '\n']).hash(&mut h);
    h.finish()
}

/// Diff the current text against the base, off-thread.
pub fn compute_marks(doc: u64, version: u64, base: Arc<Vec<u64>>, rope: ropey::Rope, bg: Sender<Bg>, waker: Waker) {
    std::thread::spawn(move || {
        let text = rope.to_string();
        let now: Vec<u64> = diff::lines(&text).iter().map(|l| hash_line(l)).collect();
        let marks = diff::marks(&diff::diff_hashes(&base, &now));
        let _ = bg.send(Bg::GitMarks { doc, version, marks });
        waker.wake();
    });
}

trait NoWindow {
    fn creation_flags_no_window(&mut self) -> &mut Self;
}

impl NoWindow for Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt;
        self.creation_flags(CREATE_NO_WINDOW)
    }
}

/// Status of every changed file under `folder` (absolute paths), for the
/// rail: one letter per file. Off-thread.
pub fn fetch_tree_status(folder: PathBuf, bg: Sender<Bg>, waker: Waker) {
    std::thread::spawn(move || {
        let entries = find_repo(&folder)
            .and_then(|root| {
                let out = run(&root, &["status", "--porcelain=v1", "-z", "-uall"], None).ok()?;
                let st = parse_status(&out);
                Some(
                    st.entries
                        .into_iter()
                        .map(|e| {
                            let code = if e.untracked() { 'U' } else if e.y != ' ' { e.y } else { e.x };
                            (root.join(e.path.replace('/', "\\")), code)
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .unwrap_or_default();
        let _ = bg.send(Bg::TreeStatus { folder, entries });
        waker.wake();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(id: &str, parents: &[&str]) -> Commit {
        Commit { id: id.into(), hash: id.into(), parents: parents.iter().map(|p| p.to_string()).collect(), refs: vec![], subject: id.into(), author: String::new(), when: String::new() }
    }

    #[test]
    fn graph_lanes_for_a_merge() {
        // m merges b into a; both come from base.
        let rows = graph(&[c("m", &["a", "b"]), c("b", &["base"]), c("a", &["base"]), c("base", &[])]);
        assert_eq!(rows[0].col, 0);
        assert_eq!(rows[0].segs, vec![(0, 0, Seg::Out), (0, 1, Seg::Out)]);
        // b sits on lane 1 while lane 0 (waiting for a) passes by.
        assert_eq!(rows[1].col, 1);
        assert!(rows[1].segs.contains(&(0, 0, Seg::Through)));
        // a joins the lane already waiting for base, so base lands there.
        assert!(rows[2].segs.contains(&(0, 1, Seg::Out)));
        assert_eq!(rows[3].col, 1);
        assert_eq!(rows[3].segs, vec![(1, 1, Seg::In)]);
    }

    #[test]
    fn show_splits_message_and_files() {
        let out = "commit abc\nAuthor: me\n\n    Fix it\n\ndiff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\n";
        let v = parse_show(out);
        assert_eq!(v[0].text, "commit abc");
        assert!(v.iter().any(|l| l.kind == LineKind::Hunk && l.text == "▸ x.rs"));
        assert!(v.iter().any(|l| l.kind == LineKind::Added && l.text == "b"));
    }

    #[test]
    fn parses_porcelain_status() {
        let out = "## main...origin/main [ahead 2, behind 1]\0M  src/a.rs\0 M b.txt\0?? new file.md\0R  new.rs\0old.rs\0";
        let st = parse_status(out);
        assert_eq!((st.branch.as_str(), st.upstream.as_deref(), st.ahead, st.behind), ("main", Some("origin/main"), 2, 1));
        let e: Vec<(&str, char, char)> = st.entries.iter().map(|e| (e.path.as_str(), e.x, e.y)).collect();
        assert_eq!(e, [("src/a.rs", 'M', ' '), ("b.txt", ' ', 'M'), ("new file.md", '?', '?'), ("new.rs", 'R', ' ')]);
        assert!(st.entries[0].staged() && !st.entries[0].unstaged());
        assert!(st.entries[2].untracked() && st.entries[2].unstaged());
    }

    #[test]
    fn parses_unified_diff() {
        let out = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n";
        let lines = parse_unified(out);
        let k: Vec<(LineKind, Option<usize>, Option<usize>)> = lines.iter().map(|l| (l.kind, l.old, l.new)).collect();
        assert_eq!(k, [
            (LineKind::Hunk, None, None),
            (LineKind::Context, Some(1), Some(1)),
            (LineKind::Removed, Some(2), None),
            (LineKind::Added, None, Some(2)),
            (LineKind::Context, Some(3), Some(3)),
        ]);
    }

    #[test]
    fn text_diff_has_context_and_numbers() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        let new = "1\n2\n3\n4\nFIVE\n6\n7\n8\n9\n";
        let d = text_diff(old, new);
        assert_eq!(d[0].text, "@@ -2,7 +2,7 @@");
        assert!(d.iter().any(|l| l.kind == LineKind::Removed && l.text == "5" && l.old == Some(5)));
        assert!(d.iter().any(|l| l.kind == LineKind::Added && l.text == "FIVE" && l.new == Some(5)));
    }
}
