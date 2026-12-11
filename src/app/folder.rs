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

fn skipped(name: &str) -> bool {
    SKIP.iter().any(|s| s.eq_ignore_ascii_case(name))
}

pub struct FolderTree {
    pub root: PathBuf,
    expanded: HashSet<PathBuf>,
    children: HashMap<PathBuf, Vec<(PathBuf, bool)>>,
    /// Every file under root (filter box), built on first use.
    index: Option<Vec<PathBuf>>,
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
        let mut t = Self { root: root.clone(), expanded: HashSet::new(), children: HashMap::new(), index: None };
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
    }

    /// Forget cached listings (files appear / disappear).
    pub fn refresh(&mut self) {
        self.children.clear();
        self.index = None;
    }

    /// All files under the root (skipping build / VCS folders), capped.
    pub fn files(&mut self) -> &Vec<PathBuf> {
        if self.index.is_none() {
            let mut out = Vec::new();
            let mut stack = vec![self.root.clone()];
            while let Some(dir) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let Ok(ft) = e.file_type() else { continue };
                    if ft.is_dir() {
                        if !skipped(&name) && !name.starts_with('.') {
                            stack.push(e.path());
                        }
                    } else if out.len() < MAX_FILES {
                        out.push(e.path());
                    }
                }
            }
            self.index = Some(out);
        }
        self.index.as_ref().unwrap()
    }

    /// Visible rows, depth-first, at most `limit`.
    pub fn rows(&mut self, limit: usize) -> Vec<TreeRow> {
        let mut out = Vec::new();
        let root = self.root.clone();
        self.walk(&root, 0, &mut out, limit);
        out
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
