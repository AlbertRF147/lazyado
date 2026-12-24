use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread;

use anyhow::Result;

use super::code::{CodeNav, NavOut};
use super::tree::{self, RowKind as TreeKind, TreeRow};
use crate::backend::Backend;
use crate::diff::{FileDiff, RowKind, UnifiedLine};
use crate::highlight::{Token, highlight};
use crate::model::*;

pub enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    pub fn from(r: Result<T>) -> Self {
        match r {
            Ok(v) => Load::Ready(v),
            Err(e) => Load::Failed(format!("{e:#}")),
        }
    }
    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(v) => Some(v),
            _ => None,
        }
    }
    pub fn as_ref(&self) -> Load<&T> {
        match self {
            Load::Loading => Load::Loading,
            Load::Ready(v) => Load::Ready(v),
            Load::Failed(e) => Load::Failed(e.clone()),
        }
    }
}

/// What can change on a PR while it is being reviewed.
pub struct Live {
    pub pr: Result<PullRequest>,
    pub rev: Result<Revision>,
    pub threads: Result<Vec<Thread>>,
    pub checks: Result<Vec<Check>>,
}

pub enum Ev {
    /// An in-place refresh, tagged with its generation; `true` when it was a timed poll.
    Live(u64, bool, Box<Live>),
    List(Stage, Result<Vec<String>>),
    Prs(Result<Vec<PullRequest>>),
    Pr(Result<PullRequest>),
    Rev(Result<(Revision, Vec<ChangedFile>, Vec<Thread>)>),
    Commits(Result<Vec<Commit>>),
    Checks(Result<Vec<Check>>),
    CommitFiles(String, Result<CommitChanges>),
    Diff(ViewKey, bool, Result<DiffData>),
    Highlight(ViewKey, bool, Vec<Vec<Token>>, Vec<Vec<Token>>),
    /// Result of opening a file, definition, references or a search; ignored unless it is the latest request.
    Code(u64, Result<NavOut, String>),
    Content(Result<(String, Vec<ContentHit>)>),
    Done(String),
    Failed(String),
    Stale(String),
    /// A file for the editor, or `None` once it is open in another pane.
    Nav(Result<Option<(PathBuf, u32)>, String>),
}

pub struct Msg {
    pub epoch: u64,
    pub ev: Ev,
    pub finishes_action: bool,
}

#[derive(Clone)]
pub enum ContentTarget {
    File(Anchor),
    Thread(u64),
    Info,
}

#[derive(Clone)]
pub struct ContentHit {
    pub target: ContentTarget,
    pub preview: String,
}

/// Runs backend calls on worker threads and reports over the channel, tagged with the
/// selection generation so stale results can be ignored.
#[derive(Clone)]
pub struct Spawner {
    pub backend: Arc<dyn Backend>,
    pub tx: Sender<Msg>,
    pub epoch: u64,
    pub repo: RepoRef,
}

impl Spawner {
    pub fn run(&self, f: impl FnOnce(&dyn Backend, &RepoRef) -> Ev + Send + 'static) {
        self.spawn(false, f);
    }

    pub fn action(&self, f: impl FnOnce(&dyn Backend, &RepoRef) -> Ev + Send + 'static) {
        self.spawn(true, f);
    }

    fn spawn(&self, finishes_action: bool, f: impl FnOnce(&dyn Backend, &RepoRef) -> Ev + Send + 'static) {
        let (b, tx, epoch, repo) = (self.backend.clone(), self.tx.clone(), self.epoch, self.repo.clone());
        let result = thread::Builder::new().name("worker".into()).spawn(move || {
            let ev = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&*b, &repo)))
                .unwrap_or_else(|_| Ev::Failed("Internal error in background task".into()));
            let _ = tx.send(Msg { epoch, ev, finishes_action });
        });
        if result.is_err() {
            let _ = self.tx.send(Msg { epoch, ev: Ev::Failed("Could not start background task".into()), finishes_action });
        }
    }

    /// Like `run`, for workers that report several results in sequence.
    pub fn run_with(&self, f: impl FnOnce(&dyn Backend, &RepoRef, &dyn Fn(Ev)) + Send + 'static) {
        let (b, tx, epoch, repo) = (self.backend.clone(), self.tx.clone(), self.epoch, self.repo.clone());
        let result = thread::Builder::new().name("worker".into()).spawn(move || {
            let send = |ev: Ev| {
                let _ = tx.send(Msg { epoch, ev, finishes_action: false });
            };
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&*b, &repo, &send))).is_err() {
                send(Ev::Failed("Internal error in background task".into()));
            }
        });
        if result.is_err() {
            let _ = self.tx.send(Msg { epoch, ev: Ev::Failed("Could not start background task".into()), finishes_action: false });
        }
    }

    pub fn task(&self, f: impl FnOnce() -> Ev + Send + 'static) {
        self.action(move |_, _| f());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Org,
    Project,
    Repo,
    Pr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Author,
    Reviewer,
}

pub fn status_label(p: &PullRequest) -> &'static str {
    match p.status {
        PrStatus::Active if p.is_draft => "draft",
        PrStatus::Active => "active",
        PrStatus::Completed => "completed",
        PrStatus::Abandoned => "abandoned",
        PrStatus::All => "",
    }
}

pub fn smart_contains(hay: &str, q: &str) -> bool {
    if q.chars().any(char::is_uppercase) {
        hay.contains(q)
    } else {
        hay.to_lowercase().contains(q)
    }
}

pub struct Select {
    pub stage: Stage,
    pub items: Load<Vec<String>>,
    pub prs: Load<Vec<PullRequest>>,
    pub status: PrStatus,
    pub title: String,
    pub author: String,
    pub reviewer: String,
    pub cursor: usize,
    pub needs_load: bool,
}

impl Select {
    pub fn new(stage: Stage) -> Self {
        Self {
            stage,
            items: Load::Loading,
            prs: Load::Loading,
            status: PrStatus::Active,
            title: String::new(),
            author: String::new(),
            reviewer: String::new(),
            cursor: 0,
            needs_load: true,
        }
    }

    pub fn filter_mut(&mut self, f: Field) -> &mut String {
        match f {
            Field::Title => &mut self.title,
            Field::Author => &mut self.author,
            Field::Reviewer => &mut self.reviewer,
        }
    }

    /// Indices of items (or PRs) passing the filters.
    pub fn visible(&self) -> Vec<usize> {
        if self.stage == Stage::Pr {
            let Load::Ready(prs) = &self.prs else { return vec![] };
            let (t, a, r) = (self.title.to_lowercase(), self.author.to_lowercase(), self.reviewer.to_lowercase());
            let has = |s: &str, q: &str| q.is_empty() || s.to_lowercase().contains(q);
            (0..prs.len())
                .filter(|&i| {
                    let p = &prs[i];
                    has(&p.title, &t)
                        && has(&p.author.name, &a)
                        && (r.is_empty() || p.reviewers.iter().any(|x| has(&x.identity.name, &r)))
                })
                .collect()
        } else {
            let Load::Ready(v) = &self.items else { return vec![] };
            (0..v.len()).filter(|&i| smart_contains(&v[i], &self.title)).collect()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Files,
    Commits,
    Threads,
    /// The main area: the diff, or the code view when one is open.
    Diff,
    Comments,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffMode {
    Unified,
    Side,
}

/// Commit id (`None` = whole PR) and file path.
pub type ViewKey = (Option<String>, String);

pub enum DiffData {
    Text { diff: FileDiff, unified: Vec<UnifiedLine> },
    Binary,
}

impl DiffData {
    pub fn text(diff: FileDiff) -> Self {
        let unified = diff.unified();
        DiffData::Text { diff, unified }
    }
}

pub struct FileView {
    pub data: Load<DiffData>,
    pub requested: bool,
    pub fresh: bool,
    /// Cursor and scroll are indices of the displayed lines of `mode`.
    pub mode: DiffMode,
    pub cursor: usize,
    pub top: usize,
    /// Syntax colors of the old and new file, per line; empty until computed.
    pub old_hl: Vec<Vec<Token>>,
    pub new_hl: Vec<Vec<Token>>,
}

impl FileView {
    fn new(mode: DiffMode) -> Self {
        Self { data: Load::Loading, requested: false, fresh: true, mode, cursor: 0, top: 0, old_hl: vec![], new_hl: vec![] }
    }

    pub fn len(&self) -> usize {
        match &self.data {
            Load::Ready(DiffData::Text { diff, unified }) => match self.mode {
                DiffMode::Unified => unified.len(),
                DiffMode::Side => diff.rows.len(),
            },
            _ => 0,
        }
    }

    fn row_of(&self, mode: DiffMode, i: usize) -> usize {
        match &self.data {
            Load::Ready(DiffData::Text { unified, .. }) if mode == DiffMode::Unified => {
                unified.get(i.min(unified.len().saturating_sub(1))).map_or(0, |u| u.row)
            }
            _ => i,
        }
    }

    fn idx_of(&self, mode: DiffMode, row: usize) -> usize {
        match &self.data {
            Load::Ready(DiffData::Text { unified, .. }) if mode == DiffMode::Unified => {
                unified.iter().position(|u| u.row >= row).unwrap_or(unified.len().saturating_sub(1))
            }
            Load::Ready(DiffData::Text { diff, .. }) => row.min(diff.rows.len().saturating_sub(1)),
            _ => 0,
        }
    }

    pub fn cursor_row(&self) -> usize {
        self.row_of(self.mode, self.cursor)
    }

    pub fn set_row(&mut self, row: usize) {
        self.cursor = self.idx_of(self.mode, row);
    }

    pub fn convert(&mut self, to: DiffMode) {
        if self.mode != to {
            let (c, t) = (self.row_of(self.mode, self.cursor), self.row_of(self.mode, self.top));
            self.cursor = self.idx_of(to, c);
            self.top = self.idx_of(to, t);
            self.mode = to;
        }
    }

    pub fn move_by(&mut self, delta: isize) {
        let max = self.len().saturating_sub(1) as isize;
        self.cursor = (self.cursor as isize + delta).clamp(0, max) as usize;
    }
}

pub struct CursorLine {
    pub side: Side,
    pub number: u32,
    pub text: String,
}

pub struct Note {
    pub text: String,
    pub error: bool,
}

pub struct Search {
    pub query: String,
    pub panel: Panel,
}

pub struct Review {
    pub id: u64,
    pub pr: Load<PullRequest>,
    pub rev: Load<Revision>,
    pub files: Load<Vec<ChangedFile>>,
    pub commits: Load<Vec<Commit>>,
    pub threads: Load<Vec<Thread>>,
    pub checks: Load<Vec<Check>>,
    pub commit_files: HashMap<String, Load<CommitChanges>>,
    /// Index into the commit list; `None` is the whole PR.
    pub scope: Option<usize>,
    pub focus: Panel,
    pub last_left: Panel,
    pub file_cur: usize,
    pub commit_cur: usize,
    pub thread_cur: usize,
    pub mode: DiffMode,
    pub eff: DiffMode,
    pub views: HashMap<ViewKey, FileView>,
    pub search: Option<Search>,
    pub jump: Option<(ViewKey, Side, u32)>,
    pub diff_w: usize,
    pub diff_h: usize,
    pub note: Option<Note>,
    pub previous_revision: Option<Revision>,
    pub restore_commit: Option<String>,
    pub restore_path: Option<String>,
    pub preferred_side: Side,
    pub full_files: HashSet<ViewKey>,
    /// Files panel: folder tree (true) or flat list.
    pub tree: bool,
    pub collapsed: HashSet<String>,
    /// Folder under the Files cursor; `None` when the cursor is on `file_cur`.
    pub cursor_dir: Option<String>,
    /// Show comments under their lines in the diff and code view.
    pub inline: bool,
    /// Whether the comments panel follows the Threads panel (true) or the diff/code cursor.
    pub comments_src: Panel,
    pub comment_idx: usize,
    pub cscroll: usize,
    pub cwidth: usize,
    pub csig: Vec<u64>,
    pub code: Option<CodeNav>,
    /// Latest code request; results of older ones are dropped.
    pub nav_gen: u64,
    pub working: Option<String>,
    /// Full screen for the file under review.
    pub zoom: bool,
    /// Files panel filter, and whether it is being typed.
    pub filter: String,
    pub filtering: bool,
    /// Latest in-place refresh; results of older ones are dropped.
    pub live_gen: u64,
    pub polling: bool,
    pub refresh_failed: bool,
    /// Iteration pushed since the one on screen.
    pub new_iteration: Option<u64>,
}

impl Review {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            pr: Load::Loading,
            rev: Load::Loading,
            files: Load::Loading,
            commits: Load::Loading,
            threads: Load::Loading,
            checks: Load::Loading,
            commit_files: HashMap::new(),
            scope: None,
            focus: Panel::Files,
            last_left: Panel::Files,
            file_cur: 0,
            commit_cur: 0,
            thread_cur: 0,
            mode: DiffMode::Side,
            eff: DiffMode::Unified,
            views: HashMap::new(),
            search: None,
            jump: None,
            diff_w: 0,
            diff_h: 0,
            note: None,
            previous_revision: None,
            restore_commit: None,
            restore_path: None,
            preferred_side: Side::Right,
            full_files: HashSet::new(),
            tree: true,
            collapsed: HashSet::new(),
            cursor_dir: None,
            inline: true,
            comments_src: Panel::Diff,
            comment_idx: 0,
            cscroll: 0,
            cwidth: 0,
            csig: vec![],
            code: None,
            nav_gen: 0,
            working: None,
            zoom: false,
            filter: String::new(),
            filtering: false,
            live_gen: 0,
            polling: false,
            refresh_failed: false,
            new_iteration: None,
        }
    }

    /// Refetch PR, comments and checks without touching what is on screen.
    pub fn refresh_live(&mut self, sp: &Spawner, poll: bool) {
        let loaded = self.rev.ready().is_some() && self.threads.ready().is_some();
        if !loaded || (poll && self.polling) {
            return;
        }
        self.live_gen += 1;
        self.polling = true;
        let (id, gen_) = (self.id, self.live_gen);
        sp.run(move |b, r| {
            Ev::Live(gen_, poll, Box::new(Live {
                pr: b.get_pull_request(r, id),
                rev: b.latest_revision(r, id),
                threads: b.threads(r, id),
                checks: b.checks(r, id),
            }))
        });
    }

    /// Apply a refresh; returns what is worth telling the user.
    pub fn apply_live(&mut self, live: Live) -> Option<String> {
        self.polling = false;
        self.refresh_failed = live.pr.is_err() || live.rev.is_err() || live.threads.is_err() || live.checks.is_err();
        let mut news = Vec::new();
        if let Ok(pr) = live.pr {
            if self.pr.ready().is_some_and(|old| old.status != pr.status || old.is_draft != pr.is_draft) {
                news.push(format!("PR is now {}", status_label(&pr)));
            }
            self.pr = Load::Ready(pr);
        }
        if let Ok(rev) = live.rev {
            let new = self.rev.ready().is_some_and(|old| old != &rev).then_some(rev.iteration);
            if new.is_some() && new != self.new_iteration {
                news.push("New changes were pushed; press R to load them".into());
            }
            self.new_iteration = new;
        }
        if let Ok(checks) = live.checks {
            self.checks = Load::Ready(checks);
        }
        if let Ok(threads) = live.threads {
            let count = |t: &[Thread]| t.iter().map(|t| t.comments.len()).sum::<usize>();
            let old = self.threads.ready().map(Vec::as_slice).unwrap_or_default();
            let added = count(&threads).saturating_sub(count(old));
            if added > 0 {
                news.push(format!("{added} new comment{}", if added == 1 { "" } else { "s" }));
            }
            let selected = old.get(self.thread_cur).map(|t| t.id);
            self.thread_cur = threads
                .iter()
                .position(|t| Some(t.id) == selected)
                .unwrap_or(self.thread_cur.min(threads.len().saturating_sub(1)));
            self.threads = Load::Ready(threads);
        }
        (!news.is_empty()).then(|| news.join(" · "))
    }

    /// Keep the selection on a file the filter shows.
    pub fn fit_filter(&mut self) {
        if self.filter.is_empty() {
            return;
        }
        let Some(current) = self.current_file() else { return };
        if tree::matches(&current.path, &self.filter) {
            return;
        }
        let first = self.file_rows().iter().find_map(|r| match r.kind {
            TreeKind::File(i) => Some(i),
            _ => None,
        });
        if let Some(i) = first {
            self.file_cur = i;
            self.cursor_dir = None;
            self.close_code();
        }
    }

    pub fn set_filter(&mut self, filter: String) {
        self.filter = filter;
        self.cursor_dir = None;
        self.fit_filter();
        self.reveal();
    }

    /// Select the next/previous file in the order the Files panel shows them.
    pub fn step_file(&mut self, forward: bool) {
        let Some(files) = self.file_list() else { return };
        let order: Vec<usize> = tree::rows(files, self.tree, &HashSet::new(), &self.filter)
            .iter()
            .filter_map(|r| match r.kind {
                TreeKind::File(i) => Some(i),
                _ => None,
            })
            .collect();
        let at = order.iter().position(|&i| i == self.file_cur);
        let next = match at {
            Some(a) if forward => order.get(a + 1),
            Some(a) => a.checked_sub(1).and_then(|a| order.get(a)),
            None => order.first(),
        };
        match next.copied() {
            Some(i) => {
                self.file_cur = i;
                self.cursor_dir = None;
                self.search = None;
                self.close_code();
                self.reveal();
            }
            None => self.info(if forward { "No next file" } else { "No previous file" }),
        }
    }

    pub fn info(&mut self, text: impl Into<String>) {
        self.note = Some(Note { text: text.into(), error: false });
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.note = Some(Note { text: text.into(), error: true });
    }

    pub fn load_all(&self, sp: &Spawner) {
        let id = self.id;
        sp.run(move |b, r| Ev::Pr(b.get_pull_request(r, id)));
        sp.run(move |b, r| {
            Ev::Rev((|| {
                let rev = b.latest_revision(r, id)?;
                let files = b.changed_files(r, id, &rev)?;
                let threads = b.threads(r, id)?;
                if b.latest_revision(r, id)? != rev {
                    anyhow::bail!("PR changed while loading; press R to refresh a consistent revision");
                }
                Ok((rev, files, threads))
            })())
        });
        sp.run(move |b, r| Ev::Commits(b.commits(r, id)));
        sp.run(move |b, r| Ev::Checks(b.checks(r, id)));
    }

    /// Drop fetched data (keeping cursors and positions) and fetch it again.
    pub fn reload(&mut self, sp: &Spawner) {
        self.previous_revision = self.rev.ready().cloned().or(self.previous_revision.take());
        self.restore_commit = self.scope_commit().map(|c| c.id.clone());
        self.restore_path = self.current_file().map(|f| f.path);
        self.scope = None;
        self.jump = None;
        self.pr = Load::Loading;
        self.rev = Load::Loading;
        self.files = Load::Loading;
        self.commits = Load::Loading;
        self.threads = Load::Loading;
        self.checks = Load::Loading;
        self.commit_files.clear();
        for v in self.views.values_mut() {
            v.data = Load::Loading;
            v.requested = false;
            v.old_hl.clear();
            v.new_hl.clear();
        }
        self.code = None;
        self.working = None;
        self.nav_gen += 1;
        self.live_gen += 1;
        self.polling = false;
        self.refresh_failed = false;
        self.new_iteration = None;
        self.load_all(sp);
    }

    /// Reselect the file that was open before a reload, once the list it was in is back.
    pub fn restore_selection(&mut self) {
        if self.restore_commit.is_some() {
            return;
        }
        if let (Some(path), Some(files)) = (&self.restore_path, self.file_list()) {
            self.file_cur = files.iter().position(|f| &f.path == path).unwrap_or(0);
            self.restore_path = None;
            self.reveal();
        }
    }

    pub fn scope_commit(&self) -> Option<&Commit> {
        self.scope.and_then(|i| self.commits.ready()?.get(i))
    }

    pub fn files(&self) -> Load<&Vec<ChangedFile>> {
        if self.restore_commit.is_some() {
            return Load::Loading;
        }
        match self.scope_commit() {
            None => self.files.as_ref(),
            Some(c) => match self.commit_files.get(&c.id) {
                None | Some(Load::Loading) => Load::Loading,
                Some(Load::Ready(cc)) => Load::Ready(&cc.files),
                Some(Load::Failed(e)) => Load::Failed(e.clone()),
            },
        }
    }

    pub fn current_file(&self) -> Option<ChangedFile> {
        self.file_list().and_then(|f| f.get(self.file_cur)).cloned()
    }

    pub fn key_for(&self, file: &ChangedFile) -> ViewKey {
        (self.scope_commit().map(|c| c.id.clone()), file.path.clone())
    }

    pub fn view(&self) -> Option<&FileView> {
        self.views.get(&self.key_for(&self.current_file()?))
    }

    pub fn view_mut(&mut self) -> Option<&mut FileView> {
        let key = self.key_for(&self.current_file()?);
        self.views.get_mut(&key)
    }

    pub fn diff(&self) -> Option<(&FileDiff, &Vec<UnifiedLine>)> {
        match &self.view()?.data {
            Load::Ready(DiffData::Text { diff, unified }) => Some((diff, unified)),
            _ => None,
        }
    }

    pub fn sync_mode(&mut self, width: usize) {
        let line = self.cursor_line();
        self.eff = if self.mode == DiffMode::Side && width >= 100 { DiffMode::Side } else { DiffMode::Unified };
        let eff = self.eff;
        if let Some(v) = self.view_mut() {
            let changed = v.mode != eff;
            v.convert(eff);
            if changed && eff == DiffMode::Unified
                && let (Some(line), Load::Ready(DiffData::Text { unified, .. })) = (&line, &v.data)
                && let Some(i) = unified.iter().position(|u| match line.side {
                    Side::Left => u.old_number == Some(line.number),
                    Side::Right => u.new_number == Some(line.number),
                })
            {
                v.cursor = i;
            }
        }
        if let Some(line) = line {
            self.preferred_side = line.side;
        }
    }

    pub fn set_scope(&mut self, scope: Option<usize>) {
        let path = self.current_file().map(|f| f.path);
        self.scope = scope;
        self.file_cur = 0;
        if let (Some(p), Some(files)) = (path, self.file_list())
            && let Some(i) = files.iter().position(|f| f.path == p)
        {
            self.file_cur = i;
        }
        self.search = None;
        self.cursor_dir = None;
        self.code = None;
        self.working = None;
        self.nav_gen += 1;
        self.fit_filter();
    }

    /// Fetch whatever the current selection needs and does not have yet.
    pub fn ensure_diff(&mut self, sp: &Spawner) {
        if let Some(c) = self.scope_commit().map(|c| c.id.clone())
            && !self.commit_files.contains_key(&c)
        {
            self.commit_files.insert(c.clone(), Load::Loading);
            sp.run(move |b, r| Ev::CommitFiles(c.clone(), b.commit_changes(r, &c)));
        }
        let Some(file) = self.current_file() else { return };
        let (old, new) = match self.scope_commit() {
            None => match self.rev.ready() {
                Some(rev) => (Some(rev.base_commit.clone()), Some(rev.source_commit.clone())),
                None => return,
            },
            Some(c) => match self.commit_files.get(&c.id).and_then(|l| l.ready()) {
                Some(cc) => (cc.parent.clone(), Some(c.id.clone())),
                None => return,
            },
        };
        let old = old.filter(|_| file.kind != ChangeKind::Add);
        let new = new.filter(|_| file.kind != ChangeKind::Delete);
        let key = self.key_for(&file);
        let full = self.full_files.contains(&key);
        let eff = self.eff;
        let view = self.views.entry(key.clone()).or_insert_with(|| FileView::new(eff));
        if view.requested {
            return;
        }
        view.requested = true;
        sp.run_with(move |b, r, send| {
            let get = |p: &str, c: &Option<String>| match c {
                Some(c) => {
                    let blob = b.file_content(r, p, c)?;
                    if blob == Blob::Missing {
                        anyhow::bail!("File {p} is unavailable at the reviewed revision");
                    }
                    Ok(blob)
                }
                None => Ok(Blob::Missing),
            };
            let old_path = file.old_path.clone().unwrap_or_else(|| file.path.clone());
            let mut texts = None;
            let res = (|| {
                let (a, n) = (get(&old_path, &old)?, get(&file.path, &new)?);
                let text = |x| match x {
                    Blob::Text(s) => Some(s),
                    Blob::Missing => Some(String::new()),
                    Blob::Binary => None,
                };
                Ok(match (text(a), text(n)) {
                    (Some(a), Some(n)) => {
                        let context = if full { a.lines().count().max(n.lines().count()) } else { 3 };
                        let mut diff = FileDiff::compute(&a, &n, context);
                        if full && diff.rows.is_empty() {
                            diff.rows = n.lines().enumerate().map(|(i, text)| {
                                let line = crate::diff::DiffLine {
                                    number: i as u32 + 1, text: text.into(), emphasis: vec![],
                                };
                                crate::diff::Row { kind: RowKind::Context, header: None, left: Some(line.clone()), right: Some(line) }
                            }).collect();
                        }
                        texts = Some((a, n));
                        DiffData::text(diff)
                    }
                    _ => DiffData::Binary,
                })
            })();
            send(Ev::Diff(key.clone(), full, res));
            if let Some((a, n)) = texts {
                send(Ev::Highlight(key, full, highlight(&old_path, &a), highlight(&file.path, &n)));
            }
        });
    }

    /// Store a fetched diff, positioning a fresh view on its first change.
    pub fn diff_loaded(&mut self, key: ViewKey, data: Load<DiffData>) {
        let eff = self.eff;
        let v = self.views.entry(key).or_insert_with(|| FileView::new(eff));
        v.data = data;
        if v.fresh {
            v.fresh = false;
            if let Load::Ready(DiffData::Text { diff, .. }) = &v.data
                && let Some(&r) = diff.change_starts().first()
            {
                v.set_row(r);
                v.top = v.cursor.saturating_sub(3);
            }
        }
        v.cursor = v.cursor.min(v.len().saturating_sub(1));
        self.apply_jump();
    }

    pub fn apply_jump(&mut self) {
        let Some((key, side, line)) = self.jump.clone() else { return };
        let Some(file) = self.current_file() else { return };
        if self.key_for(&file) != key {
            return;
        }
        let h = self.diff_h;
        let Some(v) = self.view_mut() else { return };
        let row = match &v.data {
            Load::Ready(DiffData::Text { diff, .. }) => diff.row_for(side, line),
            _ => return,
        };
        if let Some(r) = row {
            v.set_row(r);
            if let Load::Ready(DiffData::Text { unified, .. }) = &v.data
                && v.mode == DiffMode::Unified
                && let Some(i) = unified.iter().position(|u| match side {
                    Side::Left => u.old_number == Some(line),
                    Side::Right => u.new_number == Some(line),
                })
            {
                v.cursor = i;
            }
            v.top = v.cursor.saturating_sub(h / 3);
        }
        self.jump = None;
    }

    pub fn cursor_line(&self) -> Option<CursorLine> {
        let v = self.view()?;
        let (diff, unified) = self.diff()?;
        match v.mode {
            DiffMode::Unified => {
                let u = unified.get(v.cursor)?;
                match u.kind {
                    RowKind::Removed => Some(CursorLine { side: Side::Left, number: u.old_number?, text: u.text.clone() }),
                    RowKind::Added | RowKind::Context => {
                        Some(CursorLine { side: Side::Right, number: u.new_number?, text: u.text.clone() })
                    }
                    _ => None,
                }
            }
            DiffMode::Side => {
                let row = diff.rows.get(v.cursor)?;
                let (side, l) = match (&row.right, &row.left) {
                    (_, Some(l)) if self.preferred_side == Side::Left => (Side::Left, l),
                    (Some(r), _) if row.kind != RowKind::Removed => (Side::Right, r),
                    (_, Some(l)) => (Side::Left, l),
                    _ => return None,
                };
                Some(CursorLine { side, number: l.number, text: l.text.clone() })
            }
        }
    }

    /// Thread indices anchored on each diff row of the current file (whole-PR scope only).
    pub fn thread_rows(&self) -> HashMap<usize, Vec<usize>> {
        let mut map: HashMap<usize, Vec<usize>> = HashMap::new();
        let (Some(file), Some((diff, _)), Some(threads), None) =
            (self.current_file(), self.diff(), self.threads.ready(), self.scope)
        else {
            return map;
        };
        for (i, t) in threads.iter().enumerate() {
            if let Some(a) = &t.anchor
                && (a.path == file.path || Some(&a.path) == file.old_path.as_ref())
                && let Some(row) = diff.row_for(a.side, a.line)
            {
                map.entry(row).or_default().push(i);
            }
        }
        map
    }

    pub fn threads_at_cursor(&self) -> Vec<usize> {
        let Some(v) = self.view() else { return vec![] };
        self.thread_rows().remove(&v.cursor_row()).unwrap_or_default()
    }

    pub fn thread_count(&self, path: &str) -> usize {
        match (self.threads.ready(), self.scope) {
            (Some(t), None) => t.iter().filter(|t| t.anchor.as_ref().is_some_and(|a| a.path == path)).count(),
            _ => 0,
        }
    }

    pub fn change(&mut self, forward: bool) {
        let Some(v) = self.view() else { return };
        let Some((diff, _)) = self.diff() else { return };
        let row = v.cursor_row();
        let starts = diff.change_starts();
        let target = if forward {
            starts.iter().find(|&&s| s > row)
        } else {
            starts.iter().rev().find(|&&s| s < row)
        };
        match target.copied() {
            Some(t) => {
                if let Some(v) = self.view_mut() {
                    v.set_row(t);
                }
            }
            None => self.info(if forward { "No next change" } else { "No previous change" }),
        }
    }

    /// Jump to the next/previous search match in the diff or code view.
    pub fn search_step(&mut self, forward: bool, inclusive: bool) {
        let Some(s) = &self.search else { return };
        let q = s.query.clone();
        if self.code.is_some() {
            return self.code_search_step(forward, inclusive, &q);
        }
        let Some((diff, _)) = self.diff() else { return };
        let hits = diff.search(&q);
        let row = self.view().map_or(0, |v| v.cursor_row());
        let next = if forward {
            hits.iter().find(|&&r| r > row || inclusive && r == row).or(hits.first())
        } else {
            hits.iter().rev().find(|&&r| r < row || inclusive && r == row).or(hits.last())
        };
        match next.copied() {
            Some(r) => {
                let h = self.diff_h;
                if let Some(v) = self.view_mut() {
                    v.set_row(r);
                    if v.cursor < v.top || v.cursor >= v.top + h {
                        v.top = v.cursor.saturating_sub(h / 3);
                    }
                }
                let n = hits.iter().position(|&x| x == r).unwrap_or(0) + 1;
                self.info(format!("Match {n}/{} for \"{q}\"", hits.len()));
            }
            None => self.error(format!("No match for \"{q}\"")),
        }
    }
}

impl Review {
    pub fn file_list(&self) -> Option<&Vec<ChangedFile>> {
        match self.files() {
            Load::Ready(v) => Some(v),
            _ => None,
        }
    }

    /// Show a thread at its diff line; `false` for threads without a code location.
    pub fn jump_to_thread(&mut self, i: usize, sp: &Spawner) -> bool {
        let Some(a) = self.threads.ready().and_then(|t| t.get(i)).and_then(|t| t.anchor.clone()) else {
            return false;
        };
        self.set_scope(None);
        let idx = self.file_list().and_then(|f| {
            f.iter().position(|f| f.path == a.path || f.old_path.as_deref() == Some(&a.path))
        });
        let Some(idx) = idx else {
            self.error(format!("{} is not part of this revision", a.path));
            return true;
        };
        self.file_cur = idx;
        self.cursor_dir = None;
        self.reveal();
        self.focus = Panel::Diff;
        if let Some(f) = self.current_file() {
            self.jump = Some((self.key_for(&f), a.side, a.line));
        }
        self.ensure_diff(sp);
        self.apply_jump();
        true
    }
}

impl Review {
    /// Leave the code view and drop any navigation still in flight.
    pub fn close_code(&mut self) {
        self.code = None;
        self.working = None;
        self.nav_gen += 1;
    }

    pub fn file_rows(&self) -> Vec<TreeRow> {
        self.file_list().map_or(vec![], |f| tree::rows(f, self.tree, &self.collapsed, &self.filter))
    }

    /// Row under the Files cursor.
    pub fn sel_row(&self, rows: &[TreeRow]) -> usize {
        rows.iter()
            .position(|r| match (&r.kind, &self.cursor_dir) {
                (TreeKind::Dir { path, .. }, Some(d)) => path == d,
                (TreeKind::File(i), None) => *i == self.file_cur,
                _ => false,
            })
            .unwrap_or(0)
    }

    pub fn select_row(&mut self, rows: &[TreeRow], i: usize) {
        match rows.get(i).map(|r| &r.kind) {
            Some(TreeKind::Dir { path, .. }) => self.cursor_dir = Some(path.clone()),
            Some(TreeKind::File(f)) => {
                self.file_cur = *f;
                self.cursor_dir = None;
            }
            None => {}
        }
    }

    /// Unfilter and unfold as needed so the selected file has a row.
    pub fn reveal(&mut self) {
        if self.cursor_dir.is_none()
            && self.current_file().is_some_and(|f| !tree::matches(&f.path, &self.filter))
        {
            self.filter.clear();
        }
        if !self.tree || self.cursor_dir.is_some() {
            return;
        }
        if let Some(f) = self.current_file() {
            for a in tree::ancestors(&f.path) {
                self.collapsed.remove(&a);
            }
        }
    }

    pub fn toggle_dir(&mut self, path: &str) {
        if !self.collapsed.remove(path) {
            self.collapsed.insert(path.to_string());
        }
    }

    /// Threads shown in the comments panel: the Threads selection or those at the cursor.
    pub fn active_threads(&self) -> Vec<usize> {
        let Some(ts) = self.threads.ready() else { return vec![] };
        if self.comments_src == Panel::Threads {
            return if self.thread_cur < ts.len() { vec![self.thread_cur] } else { vec![] };
        }
        if self.code.is_some() { self.code_threads() } else { self.threads_at_cursor() }
    }

    pub fn active_refs(&self) -> Vec<&Thread> {
        let Some(ts) = self.threads.ready() else { return vec![] };
        self.active_threads().into_iter().filter_map(|i| ts.get(i)).collect()
    }

    pub fn current_thread(&self) -> Option<&Thread> {
        let v = self.active_refs();
        v.get(self.comment_idx.min(v.len().saturating_sub(1))).copied()
    }

    /// Threads by displayed line of the current diff, for inline rendering.
    pub fn inline_threads(&self) -> HashMap<usize, Vec<usize>> {
        let mut map: HashMap<usize, Vec<usize>> = HashMap::new();
        let (Some(file), Some(v), Some((diff, unified)), Some(threads), None) =
            (self.current_file(), self.view(), self.diff(), self.threads.ready(), self.scope)
        else {
            return map;
        };
        for (i, t) in threads.iter().enumerate() {
            let Some(a) = &t.anchor else { continue };
            if a.path != file.path && Some(&a.path) != file.old_path.as_ref() {
                continue;
            }
            let at = match v.mode {
                DiffMode::Side => diff.row_for(a.side, a.line),
                DiffMode::Unified => unified.iter().position(|u| match a.side {
                    Side::Left => u.old_number == Some(a.line),
                    Side::Right => u.new_number == Some(a.line),
                }),
            };
            if let Some(at) = at {
                map.entry(at).or_default().push(i);
            }
        }
        map
    }
}
