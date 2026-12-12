//! Folder: a lazily read tree for the rail's Folder view, and find-in-folder
//! (runs on a background thread, results land in a read-only tab).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

use crate::text::search::{self, SearchOptions};

/// Folders never worth showing or searching.
const SKIP: &[&str] = &[".git", ".hg", ".svn", "target", "node_modules", "__pycache__", ".venv", "venv", "dist", "build", ".idea", ".vs", "bin", "obj"];
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_FILES: usize = 20_000;
const MAX_HITS: usize = 5_000;

/// Hidden / system entries (AppData, desktop.ini...) stay out of view,
/// like Explorer's default. Cheap: the directory listing carries the bits.
fn hidden(e: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    e.metadata().map(|m| m.file_attributes() & (0x2 | 0x4) != 0).unwrap_or(false)
}

fn skipped(name: &str) -> bool {
    SKIP.iter().any(|s| s.eq_ignore_ascii_case(name))
}

pub struct FolderTree {
    pub root: PathBuf,
    expanded: HashSet<PathBuf>,
    children: HashMap<PathBuf, Vec<(PathBuf, bool)>>,
    /// Every file under root (filter box), built off-thread on first use.
    index: Index,
    /// Visible rows, rebuilt only when a folder opens / closes / refreshes.
    rows: Option<Vec<TreeRow>>,
    /// Last filter query and its matches (repaints don't re-score).
    filtered: Option<(String, Vec<TreeRow>)>,
}

enum Index {
    Idle,
    Building(Receiver<Vec<PathBuf>>),
    Ready(Vec<PathBuf>),
}

/// Walk `root` for files, skipping build / VCS / hidden folders; stops at
/// the cap instead of walking the rest of a huge tree.
fn index_files(root: PathBuf) -> Vec<PathBuf> {
    let mut out = Vec::new();
    // Breadth-first: files near the root are found before the cap.
    let mut queue = std::collections::VecDeque::from([root]);
    while let Some(dir) = queue.pop_front() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if hidden(&e) {
                continue;
            }
            let name = e.file_name();
            let name = name.to_string_lossy();
            if ft.is_dir() {
                if !skipped(&name) && !name.starts_with('.') && !ft.is_symlink() {
                    queue.push_back(e.path());
                }
            } else {
                out.push(e.path());
                if out.len() >= MAX_FILES {
                    return out;
                }
            }
        }
    }
    out
}

/// One visible row of the tree.
#[derive(Debug, Clone)]
pub struct TreeRow {
    pub path: PathBuf,
    pub is_dir: bool,
    pub depth: usize,
    pub expanded: bool,
}

impl FolderTree {
    pub fn new(root: PathBuf) -> Self {
        let mut t = Self { root: root.clone(), expanded: HashSet::new(), children: HashMap::new(), index: Index::Idle, rows: None, filtered: None };
        t.expanded.insert(root);
        t
    }

    pub fn name(&self) -> String {
        self.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.root.display().to_string())
    }

    fn list(&mut self, dir: &Path) -> &Vec<(PathBuf, bool)> {
        self.children.entry(dir.to_path_buf()).or_insert_with(|| {
            let mut entries: Vec<(PathBuf, bool)> = std::fs::read_dir(dir)
                .map(|rd| {
                    rd.flatten()
                        .filter_map(|e| {
                            if hidden(&e) {
                                return None;
                            }
                            let name = e.file_name().to_string_lossy().into_owned();
                            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                            (!(is_dir && skipped(&name)) && !name.starts_with('.') || name == ".gitignore").then_some((e.path(), is_dir))
                        })
                        .collect()
                })
                .unwrap_or_default();
            entries.sort_by(|a, b| {
                b.1.cmp(&a.1).then_with(|| {
                    let an = a.0.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                    let bn = b.0.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                    an.cmp(&bn)
                })
            });
            entries
        })
    }

    pub fn toggle(&mut self, dir: &Path) {
        if !self.expanded.remove(dir) {
            self.expanded.insert(dir.to_path_buf());
        }
        self.rows = None;
    }

    /// Forget cached listings (files appear / disappear).
    pub fn refresh(&mut self) {
        self.children.clear();
        self.index = Index::Idle;
        self.rows = None;
        self.filtered = None;
    }

    /// True while the file index is being built in the background.
    pub fn indexing(&self) -> bool {
        matches!(self.index, Index::Building(_))
    }

    /// Poll the background index; true when it just finished.
    pub fn poll_index(&mut self) -> bool {
        if let Index::Building(rx) = &self.index {
            if let Ok(files) = rx.try_recv() {
                self.index = Index::Ready(files);
                self.filtered = None;
                return true;
            }
        }
        false
    }

    /// Files whose name matches `query`, best first (None while indexing;
    /// the first call starts the index on a background thread).
    pub fn filter(&mut self, query: &str) -> Option<&[TreeRow]> {
        match &self.index {
            Index::Idle => {
                let (tx, rx) = std::sync::mpsc::channel();
                let root = self.root.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(index_files(root));
                });
                self.index = Index::Building(rx);
                return None;
            }
            Index::Building(_) => {
                self.poll_index();
                if self.indexing() {
                    return None;
                }
            }
            Index::Ready(_) => {}
        }
        let Index::Ready(files) = &self.index else { return None };
        if self.filtered.as_ref().map(|(q, _)| q != query).unwrap_or(true) {
            let mut scored: Vec<(i32, &PathBuf)> = files
                .iter()
                .filter_map(|p| super::fuzzy_score(query, &p.file_name()?.to_string_lossy()).map(|s| (s, p)))
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0));
            let rows = scored.into_iter().take(300).map(|(_, path)| TreeRow { path: path.clone(), is_dir: false, depth: 0, expanded: false }).collect();
            self.filtered = Some((query.to_string(), rows));
        }
        self.filtered.as_ref().map(|(_, r)| r.as_slice())
    }

    /// Visible rows, depth-first, at most `limit` (cached).
    pub fn rows(&mut self, limit: usize) -> &[TreeRow] {
        if self.rows.is_none() {
            let mut out = Vec::new();
            let root = self.root.clone();
            self.walk(&root, 0, &mut out, limit);
            self.rows = Some(out);
        }
        self.rows.as_deref().unwrap_or(&[])
    }

    fn walk(&mut self, dir: &Path, depth: usize, out: &mut Vec<TreeRow>, limit: usize) {
        let entries = self.list(dir).clone();
        for (path, is_dir) in entries {
            if out.len() >= limit {
                return;
            }
            let expanded = is_dir && self.expanded.contains(&path);
            out.push(TreeRow { path: path.clone(), is_dir, depth, expanded });
            if expanded {
                self.walk(&path, depth + 1, out, limit);
            }
        }
    }
}

pub struct Hit {
    pub path: PathBuf,
    pub line: usize,
    pub col: usize,
    pub text: String,
}

pub struct SearchDone {
    pub query: String,
    pub root: PathBuf,
    pub hits: Vec<Hit>,
    pub files: usize,
    pub capped: bool,
    pub error: Option<String>,
}

/// Search every text file under `root` on a background thread.
pub fn search(root: PathBuf, query: String, opts: SearchOptions) -> Receiver<SearchDone> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let done = match search::compile(&query, &opts) {
            Err(e) => SearchDone { query, root, hits: Vec::new(), files: 0, capped: false, error: Some(e) },
            Ok(re) => {
                let mut hits = Vec::new();
                let mut files = 0usize;
                let mut capped = false;
                let mut stack = vec![root.clone()];
                'outer: while let Some(dir) = stack.pop() {
                    let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                    let mut entries: Vec<_> = rd.flatten().collect();
                    entries.sort_by_key(|e| e.file_name());
                    for e in entries {
                        let name = e.file_name().to_string_lossy().into_owned();
                        let Ok(ft) = e.file_type() else { continue };
                        if ft.is_dir() {
                            if !skipped(&name) && !name.starts_with('.') {
                                stack.push(e.path());
                            }
                            continue;
                        }
                        if files >= MAX_FILES {
                            capped = true;
                            break 'outer;
                        }
                        if e.metadata().map(|m| m.len() > MAX_FILE_BYTES).unwrap_or(true) {
                            continue;
                        }
                        let Ok(bytes) = std::fs::read(e.path()) else { continue };
                        if bytes.iter().take(8192).any(|b| *b == 0) {
                            continue; // binary
                        }
                        files += 1;
                        let (text, _, _) = crate::text::encoding::decode(bytes);
                        for (ln, line) in text.lines().enumerate() {
                            if let Some(m) = re.find(line) {
                                let col = line[..m.start()].chars().count();
                                let shown: String = line.trim_end().chars().take(240).collect();
                                hits.push(Hit { path: e.path(), line: ln, col, text: shown });
                                if hits.len() >= MAX_HITS {
                                    capped = true;
                                    break 'outer;
                                }
                            }
                        }
                    }
                }
                SearchDone { query, root, hits, files, capped, error: None }
            }
        };
        let _ = tx.send(done);
    });
    rx
}

/// Lay results out as text plus a per-line jump table.
pub fn render(done: &SearchDone) -> (String, Vec<Option<(PathBuf, usize, usize)>>) {
    let mut text = String::new();
    let mut map = Vec::new();
    let files: HashSet<&Path> = done.hits.iter().map(|h| h.path.as_path()).collect();
    let more = if done.capped { "+" } else { "" };
    text.push_str(&format!(
        "Search \"{}\" · {}{} matches in {} of {} files · {}\n",
        done.query,
        done.hits.len(),
        more,
        files.len(),
        done.files,
        done.root.display()
    ));
    map.push(None);
    if let Some(e) = &done.error {
        text.push_str(&format!("\n{e}\n"));
        map.push(None);
        map.push(None);
        return (text, map);
    }
    let mut last: Option<&Path> = None;
    for h in &done.hits {
        if last != Some(h.path.as_path()) {
            text.push('\n');
            map.push(None);
            let rel = h.path.strip_prefix(&done.root).unwrap_or(&h.path);
            text.push_str(&format!("{}\n", rel.display()));
            map.push(Some((h.path.clone(), h.line, h.col)));
            last = Some(h.path.as_path());
        }
        text.push_str(&format!("  {:>5}: {}\n", h.line + 1, h.text));
        map.push(Some((h.path.clone(), h.line, h.col)));
    }
    (text, map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_indexes_off_thread_and_skips_build_folders() {
        let root = std::env::temp_dir().join(format!("np-idx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        std::fs::write(root.join("src/main.rs"), "").unwrap();
        std::fs::write(root.join("node_modules/pkg/main.js"), "").unwrap();
        let mut tree = FolderTree::new(root.clone());
        // First call only starts the index.
        assert!(tree.filter("main").is_none());
        let mut found = None;
        for _ in 0..200 {
            if let Some(rows) = tree.filter("main") {
                found = Some(rows.iter().map(|r| r.path.clone()).collect::<Vec<_>>());
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let found = found.expect("index finished");
        assert_eq!(found, vec![root.join("src").join("main.rs")]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn render_lists_files_and_lines() {
        let done = SearchDone {
            query: "x".into(),
            root: PathBuf::from("C:\\r"),
            hits: vec![
                Hit { path: PathBuf::from("C:\\r\\a.txt"), line: 2, col: 1, text: "ax".into() },
                Hit { path: PathBuf::from("C:\\r\\a.txt"), line: 9, col: 0, text: "x".into() },
            ],
            files: 1,
            capped: false,
            error: None,
        };
        let (text, map) = render(&done);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("Search \"x\" · 2 matches in 1 of 1 files"));
        assert_eq!(lines[2], "a.txt");
        assert_eq!(lines[3], "      3: ax");
        assert_eq!(map.len(), lines.len());
        assert_eq!(map[3].as_ref().unwrap().1, 2);
    }
}
