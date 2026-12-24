//! The in-app code view: a whole file at a reviewed revision, with PR changes marked, a symbol
//! cursor, navigation history, and the worker functions behind definition/references/search.
#![allow(clippy::too_many_arguments)]

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::backend::Backend;
use crate::diff::{FileDiff, RowKind};
use crate::highlight::{Token, highlight};
use crate::model::*;
use crate::nav;

use super::state::{Ev, Panel, Review, Spawner, smart_contains};

/// What the code view is relative to: the reviewed commit pair and the changed files.
pub struct CodeCtx {
    pub new_commit: String,
    pub old_commit: Option<String>,
    pub files: Vec<ChangedFile>,
}

impl CodeCtx {
    /// The changed file shown on `side` under `path`.
    pub fn pr_file(&self, side: Side, path: &str) -> Option<&ChangedFile> {
        self.files.iter().find(|f| match side {
            Side::Right => f.path == path && f.kind != ChangeKind::Delete,
            Side::Left => f.old_path.as_deref().unwrap_or(&f.path) == path && f.kind != ChangeKind::Add,
        })
    }

    pub fn commit(&self, side: Side) -> Option<&String> {
        match side {
            Side::Right => Some(&self.new_commit),
            Side::Left => self.old_commit.as_ref(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    None,
    Added,
    Modified,
    /// A line that the PR removes (only on the old side).
    Removed,
}

pub struct RemovedLine {
    pub number: u32,
    pub text: String,
    pub tokens: Vec<Token>,
}

pub struct CodeView {
    pub ctx: Arc<CodeCtx>,
    pub side: Side,
    pub path: String,
    pub commit: String,
    /// Set when the file is part of the PR.
    pub pr_kind: Option<ChangeKind>,
    pub lines: Vec<String>,
    pub hl: Vec<Vec<Token>>,
    pub marks: Vec<Mark>,
    /// Removed lines to show before line index `.0`.
    pub removed: Vec<(usize, Vec<RemovedLine>)>,
    /// Line indices where a block of changes starts.
    pub changes: Vec<usize>,
    pub cursor: usize,
    /// Symbol cursor: character column of the start of an identifier.
    pub col: usize,
    pub top: usize,
    pub center: bool,
}

impl CodeView {
    pub fn number(&self) -> u32 {
        self.cursor as u32 + 1
    }

    pub fn line(&self) -> &str {
        self.lines.get(self.cursor).map_or("", String::as_str)
    }

    pub fn idents(&self) -> Vec<(u32, String)> {
        nav::identifiers(self.line())
    }

    /// Keep the symbol cursor on an identifier of the current line.
    pub fn snap(&mut self) {
        let ids = self.idents();
        let col = self.col as u32;
        let pick = ids
            .iter()
            .rev()
            .find(|(c, t)| *c <= col && col < c + t.chars().count() as u32)
            .or_else(|| ids.iter().find(|(c, _)| *c >= col))
            .or(ids.last());
        self.col = pick.map_or(0, |(c, _)| *c as usize);
    }

    pub fn move_lines(&mut self, delta: isize) {
        let max = self.lines.len().saturating_sub(1) as isize;
        self.cursor = (self.cursor as isize + delta).clamp(0, max) as usize;
        self.snap();
    }

    pub fn set_line(&mut self, i: usize) {
        self.cursor = i.min(self.lines.len().saturating_sub(1));
        self.snap();
    }

    pub fn move_col(&mut self, forward: bool) {
        let ids = self.idents();
        let col = self.col as u32;
        let next = if forward { ids.iter().find(|(c, _)| *c > col) } else { ids.iter().rev().find(|(c, _)| *c < col) };
        if let Some((c, _)) = next {
            self.col = *c as usize;
        }
    }

    /// Byte range of the identifier under the symbol cursor.
    pub fn ident_range(&self) -> Option<Range<usize>> {
        let (_, text) = self.idents().into_iter().find(|(c, _)| *c as usize == self.col)?;
        let line = self.line();
        let start = line.char_indices().nth(self.col)?.0;
        Some(start..start + text.len())
    }

    pub fn change(&mut self, forward: bool) -> bool {
        let cur = self.cursor;
        let target = if forward {
            self.changes.iter().find(|&&c| c > cur)
        } else {
            self.changes.iter().rev().find(|&&c| c < cur)
        };
        match target.copied() {
            Some(t) => {
                self.set_line(t);
                self.center = true;
                true
            }
            None => false,
        }
    }

    pub fn search(&self, q: &str) -> Vec<usize> {
        if q.is_empty() {
            return vec![];
        }
        (0..self.lines.len()).filter(|&i| smart_contains(&self.lines[i], q)).collect()
    }

    pub fn status_label(&self) -> String {
        match (self.pr_kind, self.side) {
            (None, _) => "not part of this PR".into(),
            (Some(ChangeKind::Add), _) => "PR: added".into(),
            (Some(ChangeKind::Delete), _) => "PR: deleted".into(),
            (Some(ChangeKind::Rename), _) => "PR: renamed".into(),
            (Some(ChangeKind::Edit), _) => "PR: modified".into(),
        }
    }
}

#[derive(Clone)]
pub struct CodeTarget {
    pub ctx: Arc<CodeCtx>,
    pub side: Side,
    pub path: String,
    pub line: u32,
    pub col: u32,
    /// Local clone to read from instead of the backend.
    pub checkout: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub path: String,
    pub line: u32,
    pub col: u32,
    pub text: String,
}

pub enum NavOut {
    Open(Box<CodeView>),
    List { title: String, hits: Vec<Hit>, checkout: Option<PathBuf>, ctx: Arc<CodeCtx>, side: Side },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymKind {
    Definition,
    References,
}

#[derive(Clone)]
pub struct SymReq {
    pub kind: SymKind,
    pub ctx: Arc<CodeCtx>,
    pub side: Side,
    pub commit: String,
    pub path: String,
    pub line: u32,
    pub col: u32,
}

fn short(id: &str) -> &str {
    &id[..id.char_indices().nth(8).map_or(id.len(), |(i, _)| i)]
}

fn backend_text(b: &dyn Backend, repo: &RepoRef, path: &str, commit: &str) -> Result<Option<String>, String> {
    match b.file_content(repo, path, commit) {
        Ok(Blob::Text(s)) => Ok(Some(s)),
        Ok(Blob::Missing) => Ok(None),
        Ok(Blob::Binary) => Err(format!("{path} is a binary file")),
        Err(e) => Err(format!("{e:#}")),
    }
}

/// Load a file for the code view (worker thread).
pub fn load(b: &dyn Backend, repo: &RepoRef, t: CodeTarget) -> Result<CodeView, String> {
    let commit = t.ctx.commit(t.side).cloned().ok_or("This file has no old revision")?;
    let text = match t.checkout.as_deref().and_then(|c| nav::read_file(c, &commit, &t.path)) {
        Some(s) => s,
        None => backend_text(b, repo, &t.path, &commit)?
            .ok_or_else(|| format!("{} does not exist at {}", t.path, short(&commit)))?,
    };
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut hl = highlight(&t.path, &text);
    hl.resize_with(lines.len(), Vec::new);
    let pr = t.ctx.pr_file(t.side, &t.path).cloned();
    let mut view = CodeView {
        ctx: t.ctx.clone(),
        side: t.side,
        path: t.path.clone(),
        commit,
        pr_kind: pr.as_ref().map(|f| f.kind),
        marks: vec![Mark::None; lines.len()],
        lines,
        hl,
        removed: vec![],
        changes: vec![],
        cursor: (t.line as usize).saturating_sub(1),
        col: t.col as usize,
        top: 0,
        center: true,
    };
    if let Some(f) = pr {
        mark_changes(b, repo, &mut view, &f, &text);
    }
    view.set_line(view.cursor);
    Ok(view)
}

/// Compare with the other side of the PR to mark changed lines; failures just mean no marks.
fn mark_changes(b: &dyn Backend, repo: &RepoRef, v: &mut CodeView, f: &ChangedFile, text: &str) {
    let ctx = v.ctx.clone();
    let other = match v.side {
        Side::Right => {
            let old_path = f.old_path.as_deref().unwrap_or(&f.path);
            match (&ctx.old_commit, f.kind) {
                (Some(c), k) if k != ChangeKind::Add => backend_text(b, repo, old_path, c),
                _ => Ok(None),
            }
        }
        Side::Left => match f.kind {
            ChangeKind::Delete => Ok(None),
            _ => backend_text(b, repo, &f.path, &ctx.new_commit),
        },
    };
    let Ok(other) = other else { return };
    let other = other.unwrap_or_default();
    let (old, new) = if v.side == Side::Right { (other.as_str(), text) } else { (text, other.as_str()) };
    let context = old.lines().count().max(new.lines().count()) + 1;
    let diff = FileDiff::compute(old, new, context);
    match v.side {
        Side::Right => {
            let old_hl = highlight(f.old_path.as_deref().unwrap_or(&f.path), old);
            let mut pending: Vec<RemovedLine> = vec![];
            let flush = |v: &mut CodeView, pending: &mut Vec<RemovedLine>, before: usize| {
                if !pending.is_empty() {
                    v.removed.push((before, std::mem::take(pending)));
                }
            };
            for row in &diff.rows {
                match (row.kind, &row.left, &row.right) {
                    (RowKind::HunkHeader, ..) => {}
                    (RowKind::Context, _, Some(r)) => flush(v, &mut pending, r.number as usize - 1),
                    (RowKind::Added, _, Some(r)) => {
                        flush(v, &mut pending, r.number as usize - 1);
                        set_mark(v, r.number, Mark::Added);
                    }
                    (RowKind::Removed, Some(l), _) => pending.push(removed_line(l, &old_hl)),
                    (RowKind::Modified, l, Some(r)) => {
                        if let Some(l) = l {
                            pending.push(removed_line(l, &old_hl));
                        }
                        flush(v, &mut pending, r.number as usize - 1);
                        set_mark(v, r.number, Mark::Modified);
                    }
                    _ => {}
                }
            }
            let end = v.lines.len();
            flush(v, &mut pending, end);
        }
        Side::Left => {
            for row in &diff.rows {
                if matches!(row.kind, RowKind::Removed | RowKind::Modified)
                    && let Some(l) = &row.left
                {
                    set_mark(v, l.number, Mark::Removed);
                }
            }
        }
    }
    let n = v.lines.len();
    let mut starts: Vec<usize> = (0..n).filter(|&i| v.marks[i] != Mark::None && (i == 0 || v.marks[i - 1] == Mark::None)).collect();
    starts.extend(v.removed.iter().map(|(b, _)| (*b).min(n.saturating_sub(1))));
    starts.sort_unstable();
    starts.dedup();
    v.changes = starts;
}

fn set_mark(v: &mut CodeView, number: u32, mark: Mark) {
    if let Some(m) = v.marks.get_mut(number as usize - 1) {
        *m = mark;
    }
}

fn removed_line(l: &crate::diff::DiffLine, old_hl: &[Vec<Token>]) -> RemovedLine {
    RemovedLine { number: l.number, text: l.text.clone(), tokens: old_hl.get(l.number as usize - 1).cloned().unwrap_or_default() }
}

/// Where navigation reads from: the local clone, or just the PR's files through the backend.
struct Sources<'a> {
    b: &'a dyn Backend,
    repo: &'a RepoRef,
    checkout: Option<PathBuf>,
    ctx: Arc<CodeCtx>,
    side: Side,
    commit: String,
}

impl Sources<'_> {
    fn new<'a>(b: &'a dyn Backend, repo: &'a RepoRef, repo_path: Option<&Path>, ctx: Arc<CodeCtx>, side: Side, commit: &str) -> Sources<'a> {
        let checkout = nav::find_checkout(repo, repo_path).ok();
        Sources { b, repo, checkout, ctx, side, commit: commit.to_string() }
    }

    fn read(&self, path: &str) -> Option<String> {
        match &self.checkout {
            Some(c) => nav::read_file(c, &self.commit, path),
            None => backend_text(self.b, self.repo, path, &self.commit).ok().flatten(),
        }
    }

    /// The PR's files on this side, for use without a clone.
    fn pr_sources(&self) -> Vec<(String, String)> {
        self.ctx
            .files
            .iter()
            .filter_map(|f| {
                let path = match self.side {
                    Side::Right => (f.kind != ChangeKind::Delete).then_some(f.path.clone()),
                    Side::Left => (f.kind != ChangeKind::Add).then(|| f.old_path.clone().unwrap_or_else(|| f.path.clone())),
                }?;
                let text = self.read(&path)?;
                Some((path, text))
            })
            .collect()
    }

    /// Whole-word or smart-case text matches, in `pathspecs` when there is a clone.
    fn grep(&self, query: &str, word: bool, pathspecs: &[String]) -> Result<Vec<Hit>, String> {
        let found: Vec<(String, u32, String)> = match &self.checkout {
            Some(c) => nav::search(c, &self.commit, query, word, pathspecs)
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|h| (h.path, h.line, h.text))
                .collect(),
            None => {
                let mut out = Vec::new();
                for (path, text) in self.pr_sources() {
                    for (i, line) in text.lines().enumerate() {
                        let found = if word { nav::identifiers(line).iter().any(|(_, t)| t == query) } else { smart_contains(line, query) };
                        if found {
                            out.push((path.clone(), i as u32 + 1, line.to_string()));
                        }
                    }
                }
                out
            }
        };
        Ok(found
            .into_iter()
            .map(|(path, line, text)| {
                let col = text.find(query).map_or(0, |i| text[..i].chars().count() as u32);
                Hit { path, line, col, text: text.trim().to_string() }
            })
            .collect())
    }

    fn open(&self, path: String, line: u32, col: u32) -> Result<NavOut, String> {
        open(self.b, self.repo, &self.ctx, self.side, self.checkout.clone(), path, line, col)
    }

    fn list(self, title: String, hits: Vec<Hit>) -> NavOut {
        let title = if self.checkout.is_none() { format!("{title} (PR files only: no local clone)") } else { title };
        NavOut::List { title, hits, checkout: self.checkout, ctx: self.ctx, side: self.side }
    }
}

fn open(b: &dyn Backend, repo: &RepoRef, ctx: &Arc<CodeCtx>, side: Side, checkout: Option<PathBuf>, path: String, line: u32, col: u32) -> Result<NavOut, String> {
    let t = CodeTarget { ctx: ctx.clone(), side, path, line, col, checkout };
    load(b, repo, t).map(|v| NavOut::Open(Box::new(v)))
}

/// Definition or references of the symbol (worker thread).
pub fn run_symbol(b: &dyn Backend, repo: &RepoRef, repo_path: Option<&Path>, req: SymReq) -> Result<NavOut, String> {
    let src = Sources::new(b, repo, repo_path, req.ctx.clone(), req.side, &req.commit);
    let text = src.read(&req.path).ok_or_else(|| match &src.checkout {
        Some(_) => format!("{} at {} is not in your clone. Run `git fetch` in it and retry.", req.path, short(&req.commit)),
        None => format!("Cannot read {}", req.path),
    })?;
    let line = text.lines().nth((req.line as usize).saturating_sub(1)).unwrap_or_default();
    let name = nav::word_at(line, req.col, false);
    let related = nav::related_files(&req.path);
    match req.kind {
        SymKind::Definition => {
            let index = match &src.checkout {
                Some(c) => nav::for_commit(c, &req.commit).map_err(|e| e.to_string())?,
                None => Arc::new(nav::Index::from_sources(src.pr_sources())),
            };
            let (defs, clear) = index.lookup(&nav::Usage { path: &req.path, line: req.line, col: req.col, text: line });
            match defs.first() {
                Some(d) if clear => src.open(d.path.clone(), d.line, d.col),
                Some(_) => {
                    let mut files: HashMap<&str, Vec<String>> = HashMap::new();
                    let hits = defs
                        .iter()
                        .map(|d| {
                            let lines = files
                                .entry(&d.path)
                                .or_insert_with(|| src.read(&d.path).unwrap_or_default().lines().map(str::to_string).collect());
                            let code = lines.get(d.line as usize - 1).map_or("", |l| l.trim());
                            let text = match &d.container {
                                Some(c) => format!("{c}: {code}"),
                                None => code.to_string(),
                            };
                            Hit { path: d.path.clone(), line: d.line, col: d.col, text }
                        })
                        .collect();
                    Ok(src.list(format!("Definitions of {name}"), hits))
                }
                // not something the index knows (another language, a library type)
                None => {
                    let hits = src.grep(&name, true, &related)?;
                    if hits.iter().all(|h| h.path == req.path && h.line == req.line) {
                        return Err(format!("{name} is not defined in this repository (probably a library)"));
                    }
                    Ok(src.list(format!("No definition of {name} in the repository; uses"), hits))
                }
            }
        }
        SymKind::References => {
            let hits = src.grep(&name, true, &related)?;
            match &hits[..] {
                [] => Err(format!("No references to {name}")),
                [h] => src.open(h.path.clone(), h.line, h.col),
                _ => Ok(src.list(format!("References to {name}"), hits)),
            }
        }
    }
}

/// Repository-wide text search at `commit` (worker thread).
pub fn run_search(b: &dyn Backend, repo: &RepoRef, repo_path: Option<&Path>, ctx: Arc<CodeCtx>, side: Side, commit: &str, query: &str) -> Result<NavOut, String> {
    let src = Sources::new(b, repo, repo_path, ctx, side, commit);
    let hits = src.grep(query, false, &[])?;
    if hits.is_empty() {
        return Err(format!("No matches for \"{query}\"."));
    }
    Ok(src.list(format!("Search: {query}"), hits))
}

/// Opened from a results list (worker thread).
pub fn open_hit(b: &dyn Backend, repo: &RepoRef, ctx: &Arc<CodeCtx>, side: Side, checkout: Option<PathBuf>, hit: &Hit) -> Result<NavOut, String> {
    open(b, repo, ctx, side, checkout, hit.path.clone(), hit.line, hit.col)
}

/// Back/forward history of opened files.
pub struct CodeNav {
    pub stack: Vec<CodeView>,
    pub at: usize,
    pub show_removed: bool,
}

impl CodeNav {
    pub fn new(first: CodeView) -> Self {
        Self { stack: vec![first], at: 0, show_removed: true }
    }

    pub fn cur(&self) -> &CodeView {
        &self.stack[self.at]
    }

    pub fn cur_mut(&mut self) -> &mut CodeView {
        &mut self.stack[self.at]
    }

    pub fn push(&mut self, v: CodeView) {
        self.stack.truncate(self.at + 1);
        self.stack.push(v);
        if self.stack.len() > 50 {
            self.stack.remove(0);
        }
        self.at = self.stack.len() - 1;
    }

    pub fn back(&mut self) -> bool {
        if self.at == 0 {
            return false;
        }
        self.at -= 1;
        true
    }

    pub fn forward(&mut self) -> bool {
        if self.at + 1 >= self.stack.len() {
            return false;
        }
        self.at += 1;
        true
    }
}

impl Review {
    /// The commit pair and changed files the current scope refers to.
    pub fn code_ctx(&self) -> Option<Arc<CodeCtx>> {
        let (new_commit, old_commit, files) = match self.scope_commit() {
            None => {
                let rev = self.rev.ready()?;
                (rev.source_commit.clone(), Some(rev.base_commit.clone()), self.files.ready()?.clone())
            }
            Some(c) => {
                let cc = self.commit_files.get(&c.id)?.ready()?;
                (c.id.clone(), cc.parent.clone(), cc.files.clone())
            }
        };
        Some(Arc::new(CodeCtx { new_commit, old_commit, files }))
    }

    /// The file or diff line under the cursor, as a code view target.
    pub fn code_target_here(&self) -> Result<CodeTarget, String> {
        let file = self.current_file().ok_or("No file selected")?;
        let ctx = self.code_ctx().ok_or("The revision is not loaded yet")?;
        let cl = if self.focus == Panel::Diff { self.cursor_line() } else { None };
        let (side, line) = match cl {
            Some(c) => (c.side, c.number),
            None => {
                let side = if file.kind == ChangeKind::Delete { Side::Left } else { Side::Right };
                let first = self.diff().and_then(|(d, _)| {
                    let r = &d.rows[*d.change_starts().first()?];
                    match side {
                        Side::Right => r.right.as_ref().or(r.left.as_ref()),
                        Side::Left => r.left.as_ref().or(r.right.as_ref()),
                    }
                    .map(|l| l.number)
                });
                (side, first.unwrap_or(1))
            }
        };
        let path = match side {
            Side::Left => file.old_path.clone().unwrap_or(file.path.clone()),
            Side::Right => file.path.clone(),
        };
        Ok(CodeTarget { ctx, side, path, line, col: 0, checkout: None })
    }

    pub fn start_code(&mut self, sp: &Spawner, t: CodeTarget, what: &str) {
        self.nav_gen += 1;
        let gen_ = self.nav_gen;
        self.working = Some(what.into());
        sp.run(move |b, r| Ev::Code(gen_, load(b, r, t).map(|v| NavOut::Open(Box::new(v)))));
    }

    pub fn push_code(&mut self, v: CodeView) {
        match &mut self.code {
            Some(nav) => nav.push(v),
            None => self.code = Some(CodeNav::new(v)),
        }
        self.focus = Panel::Diff;
    }

    /// Threads anchored on the line under the code cursor (whole-PR scope only).
    pub fn code_threads(&self) -> Vec<usize> {
        self.code_inline().remove(&self.code.as_ref().map_or(0, |n| n.cur().cursor)).unwrap_or_default()
    }

    /// Threads by line index of the code view.
    pub fn code_inline(&self) -> HashMap<usize, Vec<usize>> {
        let mut map: HashMap<usize, Vec<usize>> = HashMap::new();
        let (Some(nav), Some(threads), None) = (&self.code, self.threads.ready(), self.scope) else { return map };
        let v = nav.cur();
        for (i, t) in threads.iter().enumerate() {
            if let Some(a) = &t.anchor
                && a.side == v.side
                && a.path == v.path
                && a.line >= 1
            {
                map.entry(a.line as usize - 1).or_default().push(i);
            }
        }
        map
    }

    /// Anchor of the code cursor, for commenting.
    pub fn code_anchor(&self) -> Result<(Anchor, ChangedFile), String> {
        if self.scope.is_some() {
            return Err("Comments anchor to the reviewed revision: select \"Whole PR\" in Commits first".into());
        }
        let v = self.code.as_ref().ok_or("No file open")?.cur();
        let file = v.ctx.pr_file(v.side, &v.path).ok_or("Comments can only be added to files changed in this PR")?;
        Ok((Anchor { path: v.path.clone(), side: v.side, line: v.number() }, file.clone()))
    }

    pub fn code_search_step(&mut self, forward: bool, inclusive: bool, q: &str) {
        let Some(nav) = &mut self.code else { return };
        let v = nav.cur_mut();
        let hits = v.search(q);
        let cur = v.cursor;
        let next = if forward {
            hits.iter().find(|&&i| i > cur || inclusive && i == cur).or(hits.first())
        } else {
            hits.iter().rev().find(|&&i| i < cur || inclusive && i == cur).or(hits.last())
        };
        match next.copied() {
            Some(i) => {
                v.set_line(i);
                v.center = true;
                let n = hits.iter().position(|&h| h == i).unwrap_or(0) + 1;
                self.info(format!("Match {n}/{} for \"{q}\"", hits.len()));
            }
            None => self.error(format!("No match for \"{q}\"")),
        }
    }
}
