//! The Files panel as a folder tree (or flat list), plus path shortening.

use std::collections::{BTreeMap, HashSet};

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::model::ChangedFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    Dir { path: String, collapsed: bool },
    /// Index into the changed-file list.
    File(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    pub kind: RowKind,
    pub depth: usize,
    /// Merged folder name (`src/ui`) or file name.
    pub name: String,
    /// Folder prefix of a file in flat mode; empty otherwise.
    pub dir: String,
}

#[derive(Default)]
struct Node {
    dirs: BTreeMap<String, Node>,
    files: Vec<(String, usize)>,
}

pub fn split_path(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// Files panel filter: space-separated parts of the path that must all appear (smart case).
/// Extensions (`.cs`, `*.tsx`) are alternatives: any one of them may match.
pub fn matches(path: &str, filter: &str) -> bool {
    let (mut any_ext, mut ext_hit) = (false, false);
    for term in filter.split_whitespace() {
        let ext = term.strip_prefix('*').unwrap_or(term);
        if ext.starts_with('.') && !ext.contains('/') {
            any_ext = true;
            ext_hit |= path.to_lowercase().ends_with(&ext.to_lowercase());
        } else if !super::state::smart_contains(path, term) {
            return false;
        }
    }
    !any_ext || ext_hit
}

/// Visible rows. In tree mode single-child folders are merged and `collapsed` folders hide
/// their content; folders come before files. A filter shows its matches unfolded.
pub fn rows(files: &[ChangedFile], tree: bool, collapsed: &HashSet<String>, filter: &str) -> Vec<TreeRow> {
    let keep = files.iter().enumerate().filter(|(_, f)| matches(&f.path, filter));
    if !tree {
        return keep
            .map(|(i, f)| {
                let (dir, name) = split_path(&f.path);
                TreeRow { kind: RowKind::File(i), depth: 0, name: name.into(), dir: dir.into() }
            })
            .collect();
    }
    let mut root = Node::default();
    for (i, f) in keep {
        let mut node = &mut root;
        let (dir, name) = split_path(&f.path);
        for part in dir.split('/').filter(|p| !p.is_empty()) {
            node = node.dirs.entry(part.to_string()).or_default();
        }
        node.files.push((name.to_string(), i));
    }
    let mut out = Vec::new();
    let none = HashSet::new();
    let collapsed = if filter.trim().is_empty() { collapsed } else { &none };
    emit(&root, "", 0, collapsed, &mut out);
    out
}

fn emit(node: &Node, prefix: &str, depth: usize, collapsed: &HashSet<String>, out: &mut Vec<TreeRow>) {
    for (name, child) in &node.dirs {
        let (mut label, mut cur) = (name.clone(), child);
        while cur.files.is_empty() && cur.dirs.len() == 1 {
            let (n, c) = cur.dirs.iter().next().expect("one child");
            label.push('/');
            label.push_str(n);
            cur = c;
        }
        let path = if prefix.is_empty() { label.clone() } else { format!("{prefix}/{label}") };
        let is_collapsed = collapsed.contains(&path);
        out.push(TreeRow { kind: RowKind::Dir { path: path.clone(), collapsed: is_collapsed }, depth, name: label, dir: String::new() });
        if !is_collapsed {
            emit(cur, &path, depth + 1, collapsed, out);
        }
    }
    let mut files: Vec<&(String, usize)> = node.files.iter().collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, i) in files {
        out.push(TreeRow { kind: RowKind::File(*i), depth, name: name.clone(), dir: String::new() });
    }
}

/// Sort files in the order the tree shows them (folders before files at each level), so the
/// list index and the visual order agree.
pub fn sort_files(files: &mut [ChangedFile]) {
    fn key(path: &str) -> Vec<(bool, &str)> {
        let parts: Vec<&str> = path.split('/').collect();
        let last = parts.len() - 1;
        parts.into_iter().enumerate().map(|(i, p)| (i == last, p)).collect()
    }
    files.sort_by(|a, b| key(&a.path).cmp(&key(&b.path)));
}

/// Folder paths above `path` (`a/b/c.rs` → `a`, `a/b`).
pub fn ancestors(path: &str) -> Vec<String> {
    let (dir, _) = split_path(path);
    let mut out = Vec::new();
    let mut acc = String::new();
    for part in dir.split('/').filter(|p| !p.is_empty()) {
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(part);
        out.push(acc.clone());
    }
    out
}

pub fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

fn take_width(chars: impl Iterator<Item = char>, max: usize) -> Vec<char> {
    let mut used = 0;
    let mut out = Vec::new();
    for c in chars {
        let w = c.width().unwrap_or(0);
        if used + w > max {
            break;
        }
        used += w;
        out.push(c);
    }
    out
}

/// Fit `s` in `max` columns by replacing its middle with `…`.
pub fn middle(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let keep = max - 1;
    let head = take_width(s.chars(), keep.div_ceil(2));
    let tail: Vec<char> = take_width(s.chars().rev(), keep / 2);
    format!("{}…{}", head.into_iter().collect::<String>(), tail.into_iter().rev().collect::<String>())
}

/// Fit `s` in `max` columns by replacing its start with `…`.
pub fn tail(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let t: Vec<char> = take_width(s.chars().rev(), max - 1);
    format!("…{}", t.into_iter().rev().collect::<String>())
}

/// Shorten a folder path from the middle, keeping the first folder and the immediate parents.
pub fn shorten_dir(dir: &str, max: usize) -> String {
    if width(dir) <= max {
        return dir.to_string();
    }
    let parts: Vec<&str> = dir.split('/').collect();
    let n = parts.len();
    for k in (1..n).rev() {
        let last = parts[n - k..].join("/");
        for cand in [format!("{}/…/{last}", parts[0]), format!("…/{last}")] {
            if (k < n - 1 || cand.starts_with('…')) && width(&cand) <= max {
                return cand;
            }
        }
    }
    middle(dir, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(p: &str) -> ChangedFile {
        ChangedFile { path: p.into(), ..Default::default() }
    }

    #[test]
    fn merges_single_child_folders_and_collapses() {
        let files = [f("src/app/ui/a.rs"), f("src/app/ui/b.rs"), f("src/lib.rs"), f("README.md")];
        let all = rows(&files, true, &HashSet::new(), "");
        let names: Vec<_> = all.iter().map(|r| (r.depth, r.name.as_str())).collect();
        assert_eq!(names, [(0, "src"), (1, "app/ui"), (2, "a.rs"), (2, "b.rs"), (1, "lib.rs"), (0, "README.md")]);
        let collapsed: HashSet<String> = ["src/app/ui".to_string()].into();
        assert_eq!(rows(&files, true, &collapsed, "").len(), 4);
        assert_eq!(rows(&files, false, &collapsed, "").len(), 4);
    }

    #[test]
    fn filter_matches_names_paths_and_extensions() {
        let path = "src/Api/Users/UserStore.cs";
        for yes in ["userstore", "api/users", ".cs", "*.cs", ".ts .cs", "Users .cs", ""] {
            assert!(matches(path, yes), "{yes}");
        }
        for no in ["orders", ".ts", "userStore", "api .ts"] {
            assert!(!matches(path, no), "{no}");
        }
    }

    #[test]
    fn shortens_from_the_middle_keeping_the_parents() {
        assert_eq!(shorten_dir("src/ui/components/forms", 40), "src/ui/components/forms");
        assert_eq!(shorten_dir("src/ui/components/forms", 14), "src/…/forms");
        assert_eq!(shorten_dir("src/ui/components/forms", 8), "…/forms");
        assert!(width(&shorten_dir("verylongfoldername/another", 7)) <= 7);
        assert_eq!(middle("abcdefghij", 6), "abc…ij");
        assert_eq!(tail("abcdefghij", 6), "…fghij");
    }
}
