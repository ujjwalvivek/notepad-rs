//! Line diff (Myers, O((N+M)·D)) for gutter change markers and diff
//! views. Common prefix / suffix are trimmed first, so the usual "a few
//! lines changed" case costs a hash per line; a hard cap on D keeps a
//! pathological pair from stalling (the rest is reported as one change).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;

/// One changed region: `old` lines were replaced by `new` lines.
/// An empty `old` is a pure insertion, an empty `new` a pure deletion.
#[derive(Debug, Clone, PartialEq)]
pub struct Hunk {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// Gutter marker kinds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Added,
    Modified,
    /// Lines were removed just above this line.
    Deleted,
}

const MAX_D: usize = 4_000;

fn hash_line(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.trim_end_matches(['\r', '\n']).hash(&mut h);
    h.finish()
}

/// Lines of `text`, without their terminators. A trailing newline does
/// not make an extra empty line.
pub fn lines(text: &str) -> Vec<&str> {
    let mut v: Vec<&str> = text.split('\n').collect();
    if text.ends_with('\n') {
        v.pop();
    }
    v
}

pub fn diff_lines(old: &[&str], new: &[&str]) -> Vec<Hunk> {
    let a: Vec<u64> = old.iter().map(|l| hash_line(l)).collect();
    let b: Vec<u64> = new.iter().map(|l| hash_line(l)).collect();
    diff_hashes(&a, &b)
}

pub fn diff_hashes(a: &[u64], b: &[u64]) -> Vec<Hunk> {
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf] {
        suf += 1;
    }
    let (am, bm) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    if am.is_empty() && bm.is_empty() {
        return Vec::new();
    }
    let mut hunks = match myers(am, bm) {
        Some(h) => h,
        None => vec![Hunk { old: 0..am.len(), new: 0..bm.len() }],
    };
    for h in &mut hunks {
        h.old = h.old.start + pre..h.old.end + pre;
        h.new = h.new.start + pre..h.new.end + pre;
    }
    hunks
}

/// Myers' greedy diff; None when the edit distance exceeds MAX_D.
fn myers(a: &[u64], b: &[u64]) -> Option<Vec<Hunk>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    if n == 0 || m == 0 {
        return Some(vec![Hunk { old: 0..a.len(), new: 0..b.len() }]);
    }
    let max = ((n + m) as usize).min(MAX_D);
    let off = max as isize + 1;
    let mut v = vec![0isize; 2 * max + 3];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut found = None;
    'outer: for d in 0..=max as isize {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let idx = (k + off) as usize;
            let mut x = if k == -d || (k != d && v[idx - 1] < v[idx + 1]) { v[idx + 1] } else { v[idx - 1] + 1 };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                found = Some(d);
                break 'outer;
            }
            k += 2;
        }
    }
    let d_end = found?;
    // Backtrack into a list of (x, y) snake starts, then into hunks.
    let mut edits: Vec<(isize, isize, isize, isize)> = Vec::new(); // prev (x,y) -> (x,y) for each step
    let (mut x, mut y) = (n, m);
    for d in (1..=d_end).rev() {
        let v = &trace[d as usize];
        let k = x - y;
        let idx = (k + off) as usize;
        let prev_k = if k == -d || (k != d && v[idx - 1] < v[idx + 1]) { k + 1 } else { k - 1 };
        let prev_x = v[(prev_k + off) as usize];
        let prev_y = prev_x - prev_k;
        // Diagonal (equal) run back to the end of this step's single edit.
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
        }
        edits.push((prev_x, prev_y, x, y));
        x = prev_x;
        y = prev_y;
    }
    edits.reverse();
    // Each edit is one insertion (y grows) or deletion (x grows); merge
    // adjacent ones into hunks.
    let mut hunks: Vec<Hunk> = Vec::new();
    for (px, py, x, y) in edits {
        let (old, new) = if x > px { (px as usize..x as usize, y as usize..y as usize) } else { (x as usize..x as usize, py as usize..y as usize) };
        match hunks.last_mut() {
            Some(h) if h.old.end == old.start && h.new.end == new.start => {
                h.old.end = old.end;
                h.new.end = new.end;
            }
            _ => hunks.push(Hunk { old, new }),
        }
    }
    Some(hunks)
}

/// Gutter marks for the new text: (line, mark), sorted by line.
pub fn marks(hunks: &[Hunk]) -> Vec<(usize, Mark)> {
    let mut out = Vec::new();
    for h in hunks {
        if h.new.is_empty() {
            out.push((h.new.start, Mark::Deleted));
        } else {
            let mark = if h.old.is_empty() { Mark::Added } else { Mark::Modified };
            out.extend(h.new.clone().map(|l| (l, mark)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(a: &str, b: &str) -> Vec<Hunk> {
        diff_lines(&lines(a), &lines(b))
    }

    #[test]
    fn simple_edits() {
        assert_eq!(d("a\nb\nc\n", "a\nb\nc\n"), vec![]);
        assert_eq!(d("a\nb\nc\n", "a\nX\nc\n"), vec![Hunk { old: 1..2, new: 1..2 }]);
        assert_eq!(d("a\nc\n", "a\nb\nc\n"), vec![Hunk { old: 1..1, new: 1..2 }]);
        assert_eq!(d("a\nb\nc\n", "a\nc\n"), vec![Hunk { old: 1..2, new: 1..1 }]);
    }

    #[test]
    fn scattered_edits_are_separate_hunks() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n";
        let new = "1\nX\n3\n4\n5\n6\nY\nZ\n8\n";
        let h = d(old, new);
        assert_eq!(h, vec![Hunk { old: 1..2, new: 1..2 }, Hunk { old: 6..7, new: 6..8 }]);
        assert_eq!(marks(&h), vec![(1, Mark::Modified), (6, Mark::Modified), (7, Mark::Modified)]);
    }

    #[test]
    fn hunks_reproduce_the_new_text() {
        // Apply hunks to old and check we get new, on a messy pair.
        let old: Vec<String> = (0..60).map(|i| format!("line {}", i % 7)).collect();
        let mut new = old.clone();
        new.remove(5);
        new.insert(10, "inserted".into());
        new[30] = "changed".into();
        new.splice(40..42, ["x".to_string(), "y".into(), "z".into()]);
        let (o, n): (Vec<&str>, Vec<&str>) = (old.iter().map(|s| s.as_str()).collect(), new.iter().map(|s| s.as_str()).collect());
        let hunks = diff_lines(&o, &n);
        let mut out: Vec<&str> = Vec::new();
        let mut i = 0;
        for h in &hunks {
            out.extend(&o[i..h.old.start]);
            out.extend(&n[h.new.clone()]);
            i = h.old.end;
        }
        out.extend(&o[i..]);
        assert_eq!(out, n);
    }
}
