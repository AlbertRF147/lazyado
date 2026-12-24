use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::code::{CodeCtx, Hit, NavOut, SymKind, SymReq};
use super::codekeys::{diff_symbols, side_cycle};
use super::state::*;
use super::text::TextArea;
use crate::backend::Backend;
use crate::model::*;
use crate::nav;

#[derive(Default, Clone)]
pub struct Opts {
    pub org: Option<String>,
    pub project: Option<String>,
    pub repo: Option<String>,
    pub pr: Option<u64>,
    pub repo_path: Option<PathBuf>,
    pub demo: bool,
    /// How often an open PR is refreshed; `None` disables it.
    pub poll: Option<Duration>,
}

pub enum Screen {
    Select,
    Review(Box<Review>),
}

pub enum InputKind {
    Comment(Option<(Anchor, ChangedFile)>),
    Reply(u64),
    Search(Panel),
    Filter(Field),
    OrgName,
    ContentSearch,
    RepoSearch,
}

impl InputKind {
    pub fn multiline(&self) -> bool {
        matches!(self, InputKind::Comment(_) | InputKind::Reply(_))
    }
}

pub enum Action {
    Vote(Vote),
    Comment { text: String, anchor: Option<(Anchor, ChangedFile)> },
    Reply { thread: u64, text: String },
    Status { thread: u64, status: ThreadStatus },
    Navigate { ctx: NavCtx },
}

#[derive(Clone)]
pub struct NavCtx {
    pub commit: String,
    pub path: String,
    pub line: u32,
}

pub enum Modal {
    Help { scroll: u16 },
    Info { scroll: u16 },
    Matches { query: String, hits: Vec<ContentHit>, sel: usize },
    Input { title: String, kind: InputKind, area: TextArea },
    Confirm { text: String, action: Action },
    Vote(usize),
    Thread { ids: Vec<u64>, idx: usize, scroll: u16 },
    Pick { items: Vec<(u32, String)>, sel: usize, req: SymReq },
    Hits { title: String, hits: Vec<Hit>, sel: usize, checkout: Option<PathBuf>, ctx: Arc<CodeCtx>, side: Side },
}

pub struct App {
    pub sp: Spawner,
    pub rx: Receiver<Msg>,
    pub screen: Screen,
    pub select: Select,
    pub modal: Option<Modal>,
    pub msg: Option<Note>,
    pub repo_path: Option<PathBuf>,
    pub quit: bool,
    pub editor: Option<(PathBuf, u32)>,
    pub pending_g: bool,
    pub busy: bool,
    poll: Option<Duration>,
    last_poll: Instant,
}

pub(super) enum Step {
    No,
    Moved,
    G,
}

pub(super) fn step(cur: &mut usize, len: usize, key: &KeyEvent, g: bool, page: usize) -> Step {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let max = len.saturating_sub(1);
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => *cur = (*cur + 1).min(max),
        KeyCode::Char('k') | KeyCode::Up => *cur = cur.saturating_sub(1),
        KeyCode::Char('d') if ctrl => *cur = (*cur + page).min(max),
        KeyCode::Char('u') if ctrl => *cur = cur.saturating_sub(page),
        KeyCode::PageDown => *cur = (*cur + page * 2).min(max),
        KeyCode::PageUp => *cur = cur.saturating_sub(page * 2),
        KeyCode::Char('g') if g => *cur = 0,
        KeyCode::Char('g') => return Step::G,
        KeyCode::Home => *cur = 0,
        KeyCode::Char('G') | KeyCode::End => *cur = max,
        _ => return Step::No,
    }
    *cur = (*cur).min(max);
    Step::Moved
}

impl App {
    pub fn new(backend: Arc<dyn Backend>, opts: Opts) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut repo = RepoRef {
            org: opts.org.clone().unwrap_or_default(),
            project: opts.project.clone().unwrap_or_default(),
            repo: opts.repo.clone().unwrap_or_default(),
        };
        if opts.org.is_none() && opts.project.is_none() && opts.repo.is_none() && !opts.demo {
            let dir = opts.repo_path.clone().unwrap_or_else(|| PathBuf::from("."));
            if let Some(r) = super::remote::infer_repo(&dir) {
                repo = r;
            }
        }
        let stage = if repo.org.is_empty() {
            Stage::Org
        } else if repo.project.is_empty() {
            Stage::Project
        } else if repo.repo.is_empty() {
            Stage::Repo
        } else {
            Stage::Pr
        };
        let mut app = App {
            sp: Spawner { backend, tx, epoch: 0, repo },
            rx,
            screen: Screen::Select,
            select: Select::new(stage),
            modal: None,
            msg: None,
            repo_path: opts.repo_path,
            quit: false,
            editor: None,
            pending_g: false,
            busy: false,
            poll: opts.poll,
            last_poll: Instant::now(),
        };
        match opts.pr {
            Some(id) if stage == Stage::Pr => app.open_pr(id),
            _ => app.load_stage(),
        }
        app
    }

    fn load_stage(&mut self) {
        self.sp.epoch += 1;
        let sel = &mut self.select;
        sel.needs_load = false;
        sel.items = Load::Loading;
        sel.prs = Load::Loading;
        let (sp, stage, status) = (self.sp.clone(), sel.stage, sel.status);
        sp.run(move |b, r| match stage {
            Stage::Org => Ev::List(stage, b.list_organizations()),
            Stage::Project => Ev::List(stage, b.list_projects(&r.org)),
            Stage::Repo => Ev::List(stage, b.list_repositories(&r.org, &r.project)),
            Stage::Pr => Ev::Prs(b.list_pull_requests(r, status)),
        });
    }

    fn change_stage(&mut self, stage: Stage) {
        let status = self.select.status;
        self.select = Select::new(stage);
        self.select.status = status;
        self.load_stage();
    }

    pub fn open_pr(&mut self, id: u64) {
        self.sp.epoch += 1;
        let r = Review::new(id);
        r.load_all(&self.sp);
        self.screen = Screen::Review(Box::new(r));
        self.last_poll = Instant::now();
    }

    /// Refresh the open PR when the polling interval has passed.
    pub fn tick(&mut self) {
        if self.poll.is_none_or(|p| self.last_poll.elapsed() < p) || self.busy {
            return;
        }
        self.last_poll = Instant::now();
        if let Screen::Review(r) = &mut self.screen {
            r.refresh_live(&self.sp, true);
        }
    }

    fn go_select(&mut self) {
        self.sp.epoch += 1;
        self.screen = Screen::Select;
        self.change_stage(Stage::Pr);
    }

    pub fn review(&self) -> Option<&Review> {
        match &self.screen {
            Screen::Review(r) => Some(r),
            _ => None,
        }
    }

    fn reload(&mut self) {
        self.sp.epoch += 1;
        let sp = self.sp.clone();
        if let Screen::Review(r) = &mut self.screen {
            r.reload(&sp);
        }
    }

    // ---- worker results ----

    pub fn pump(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            if m.epoch == self.sp.epoch {
                if m.finishes_action { self.busy = false; }
                self.on_event(m.ev);
            }
        }
    }

    fn on_event(&mut self, ev: Ev) {
        let sp = self.sp.clone();
        match ev {
            Ev::List(stage, r) if stage == self.select.stage => {
                let failed = r.as_ref().is_err() || r.as_ref().is_ok_and(|items| items.is_empty());
                self.select.items = Load::from(r);
                if failed && stage == Stage::Org {
                    self.org_prompt();
                }
            }
            Ev::List(..) => {}
            Ev::Prs(r) => self.select.prs = Load::from(r),
            Ev::Failed(e) => {
                self.msg = Some(Note { text: e, error: true });
            }
            Ev::Nav(Ok(t)) => {
                self.busy = false;
                self.msg = Some(Note { text: if t.is_some() { "Opening editor…" } else { "Opened in Neovim" }.into(), error: false });
                self.editor = t;
            }
            Ev::Nav(Err(e)) => { self.busy = false; self.msg = Some(Note { text: e, error: true }); }
            Ev::Done(text) => {
                self.busy = false;
                self.msg = Some(Note { text, error: false });
                if let Screen::Review(r) = &mut self.screen {
                    r.refresh_live(&sp, false);
                }
            }
            Ev::Live(gen_, poll, live) => {
                if let Screen::Review(r) = &mut self.screen
                    && gen_ == r.live_gen
                {
                    let news = r.apply_live(*live);
                    // what the user just did is not news to them
                    if let Some(text) = news.filter(|_| poll)
                        && self.msg.as_ref().is_none_or(|m| !m.error)
                    {
                        self.msg = Some(Note { text, error: false });
                    }
                }
            }
            Ev::Stale(text) => {
                self.busy = false;
                self.msg = Some(Note { text, error: true });
                self.reload();
            }
            Ev::Content(Ok((query, hits))) => {
                self.busy = false;
                self.modal = Some(Modal::Matches { query, hits, sel: 0 });
            }
            Ev::Content(Err(e)) => {
                self.busy = false;
                self.show_error(format!("Content search failed: {e:#}"));
            }
            ev => {
                let Screen::Review(r) = &mut self.screen else { return };
                match ev {
                    Ev::Pr(x) => r.pr = Load::from(x),
                    Ev::Rev(Ok((rev, files, threads))) => {
                        if r.previous_revision.as_ref().is_some_and(|old| old != &rev)
                            && self.msg.as_ref().is_none_or(|m| !m.error)
                        {
                            r.error("PR changed during review; review the refreshed revision before voting.");
                        }
                        r.previous_revision = Some(rev.clone());
                        r.rev = Load::Ready(rev);
                        let mut files = files;
                        super::tree::sort_files(&mut files);
                        r.files = Load::Ready(files);
                        r.threads = Load::Ready(threads);
                    }
                    Ev::Rev(Err(e)) => {
                        r.rev = Load::Failed(format!("{e:#}"));
                        r.files = Load::Failed(format!("{e:#}"));
                        r.threads = Load::Failed(format!("{e:#}"));
                    }
                    Ev::Commits(x) => {
                        r.commits = Load::from(x);
                        if let Some(id) = r.restore_commit.take() {
                            r.scope = r.commits.ready().and_then(|cs| cs.iter().position(|c| c.id == id));
                        }
                        if r.scope.is_some_and(|i| r.commits.ready().is_none_or(|c| i >= c.len())) {
                            r.set_scope(None);
                        }
                    }
                    Ev::Checks(x) => r.checks = Load::from(x),
                    Ev::CommitFiles(id, x) => {
                        r.commit_files.insert(id, Load::from(x.map(|mut c| {
                            super::tree::sort_files(&mut c.files);
                            c
                        })));
                    }
                    Ev::Highlight(key, full, old, new) if r.full_files.contains(&key) == full => {
                        if let Some(v) = r.views.get_mut(&key) {
                            v.old_hl = old;
                            v.new_hl = new;
                        }
                    }
                    Ev::Code(gen_, res) if gen_ == r.nav_gen => {
                        r.working = None;
                        match res {
                            Ok(NavOut::Open(v)) => r.push_code(*v),
                            Ok(NavOut::List { title, hits, checkout, ctx, side }) if self.modal.is_none() => {
                                self.modal = Some(Modal::Hits { title, hits, sel: 0, checkout, ctx, side });
                            }
                            Ok(NavOut::List { .. }) => r.info("Results discarded: close the dialog and search again"),
                            Err(e) => r.error(e),
                        }
                    }
                    Ev::Diff(key, full, x) if r.full_files.contains(&key) == full => r.diff_loaded(key, Load::from(x)),
                    _ => {}
                }
                r.file_cur = r.file_cur.min(r.file_list().map_or(0, |f| f.len().saturating_sub(1)));
                r.restore_selection();
                r.fit_filter();
                r.ensure_diff(&sp);
                r.apply_jump();
            }
        }
        self.flush_note();
    }

    fn flush_note(&mut self) {
        if let Screen::Review(r) = &mut self.screen
            && let Some(n) = r.note.take()
        {
            self.msg = Some(n);
        }
    }

    fn org_prompt(&mut self) {
        self.modal = Some(Modal::Input {
            title: "Organization name (could not list organizations)".into(),
            kind: InputKind::OrgName,
            area: TextArea::default(),
        });
    }

    // ---- keys ----

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        self.msg = None;
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return;
        }
        if self.busy {
            self.msg = Some(Note { text: "Action in progress; wait for completion before navigating or submitting again.".into(), error: false });
            return;
        }
        let g = std::mem::take(&mut self.pending_g);
        if self.modal.is_some() {
            self.modal_key(key);
        } else if matches!(self.screen, Screen::Select) {
            self.select_key(key, g);
        } else if matches!(&self.screen, Screen::Review(r) if r.filtering) {
            self.filter_key(key);
        } else {
            self.review_key(key, g);
        }
        self.flush_note();
    }

    /// Keys while the Files filter is being typed; the list narrows with every key.
    fn filter_key(&mut self, key: KeyEvent) {
        let sp = self.sp.clone();
        let Screen::Review(r) = &mut self.screen else { return };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let mut filter = r.filter.clone();
        match key.code {
            KeyCode::Enter => r.filtering = false,
            KeyCode::Esc => {
                r.filtering = false;
                filter.clear();
            }
            KeyCode::Down | KeyCode::Up => {
                let rows = r.file_rows();
                let mut cur = r.sel_row(&rows);
                cur = if key.code == KeyCode::Down { cur + 1 } else { cur.saturating_sub(1) };
                let before = r.file_cur;
                r.select_row(&rows, cur.min(rows.len().saturating_sub(1)));
                if r.file_cur != before {
                    r.close_code();
                }
            }
            KeyCode::Backspace => {
                filter.pop();
            }
            KeyCode::Char('u') if ctrl => filter.clear(),
            KeyCode::Char(c) if !ctrl => filter.push(c),
            _ => {}
        }
        if filter != r.filter {
            r.set_filter(filter);
        }
        r.ensure_diff(&sp);
    }

    fn select_key(&mut self, key: KeyEvent, g: bool) {
        let vis = self.select.visible();
        let stage = self.select.stage;
        let page = 10;
        let mut cur = self.select.cursor.min(vis.len().saturating_sub(1));
        match step(&mut cur, vis.len(), &key, g, page) {
            Step::Moved => {
                self.select.cursor = cur;
                return;
            }
            Step::G => {
                self.pending_g = true;
                return;
            }
            Step::No => {}
        }
        let filter = |f: Field, s: &Select| {
            let text = match f {
                Field::Title => &s.title,
                Field::Author => &s.author,
                Field::Reviewer => &s.reviewer,
            };
            Modal::Input {
                title: format!("Filter by {f:?}").to_lowercase(),
                kind: InputKind::Filter(f),
                area: TextArea::new(text),
            }
        };
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc => match stage {
                Stage::Org => {}
                Stage::Project => self.change_stage(Stage::Org),
                Stage::Repo => self.change_stage(Stage::Project),
                Stage::Pr => self.change_stage(Stage::Repo),
            },
            KeyCode::Char('/') => self.modal = Some(filter(Field::Title, &self.select)),
            KeyCode::Char('a') if stage == Stage::Pr => self.modal = Some(filter(Field::Author, &self.select)),
            KeyCode::Char('r') if stage == Stage::Pr => self.modal = Some(filter(Field::Reviewer, &self.select)),
            KeyCode::Char('c') => {
                self.select.title.clear();
                self.select.author.clear();
                self.select.reviewer.clear();
            }
            KeyCode::Char('s') if stage == Stage::Pr => {
                self.select.status = match self.select.status {
                    PrStatus::Active => PrStatus::Completed,
                    PrStatus::Completed => PrStatus::Abandoned,
                    PrStatus::Abandoned => PrStatus::All,
                    PrStatus::All => PrStatus::Active,
                };
                self.load_stage();
            }
            KeyCode::Char('R') => self.load_stage(),
            KeyCode::Char('?') => self.modal = Some(Modal::Help { scroll: 0 }),
            KeyCode::Char('o') if stage == Stage::Pr => {
                if let Some(pr) = self.selected_pr()
                    && !pr.web_url.is_empty()
                {
                    let _ = open::that(&pr.web_url);
                }
            }
            KeyCode::Enter => {
                if stage == Stage::Org && matches!(self.select.items, Load::Failed(_)) {
                    return self.org_prompt();
                }
                let Some(&i) = vis.get(cur) else { return };
                let repo = &mut self.sp.repo;
                match stage {
                    Stage::Pr => {
                        if let Some(id) = self.selected_pr().map(|p| p.id) {
                            self.open_pr(id);
                        }
                    }
                    _ => {
                        let Load::Ready(items) = &self.select.items else { return };
                        let item = items[i].clone();
                        match stage {
                            Stage::Org => {
                                *repo = RepoRef { org: item, ..Default::default() };
                                self.change_stage(Stage::Project);
                            }
                            Stage::Project => {
                                repo.project = item;
                                repo.repo.clear();
                                self.change_stage(Stage::Repo);
                            }
                            _ => {
                                repo.repo = item;
                                self.change_stage(Stage::Pr);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub fn selected_pr(&self) -> Option<&PullRequest> {
        let vis = self.select.visible();
        let i = *vis.get(self.select.cursor.min(vis.len().saturating_sub(1)))?;
        self.select.prs.ready()?.get(i)
    }

    fn review_key(&mut self, key: KeyEvent, g: bool) {
        let sp = self.sp.clone();
        let Screen::Review(r) = &mut self.screen else { return };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if matches!(r.focus, Panel::Files | Panel::Commits | Panel::Threads) {
            r.last_left = r.focus;
        }
        let (commits_len, threads_len) = (
            r.commits.ready().map_or(0, |c| c.len()) + 1,
            r.threads.ready().map_or(0, |t| t.len()),
        );
        let page = (r.diff_h / 2).max(1);

        let handled = match r.focus {
            Panel::Diff if r.code.is_some() => self.code_key(key, g),
            Panel::Comments => self.comments_key(key, g),
            _ => false,
        };
        if handled {
            return;
        }
        let Screen::Review(r) = &mut self.screen else { return };
        // navigation within the focused panel
        let nav = match r.focus {
            Panel::Comments => None,
            Panel::Files => {
                let rows = r.file_rows();
                let mut cur = r.sel_row(&rows);
                let s = step(&mut cur, rows.len(), &key, g, page);
                if let Step::Moved = s {
                    let before = r.file_cur;
                    r.select_row(&rows, cur);
                    if r.file_cur != before {
                        r.close_code();
                    }
                }
                Some(s)
            }
            Panel::Commits => Some(step(&mut r.commit_cur, commits_len, &key, g, page)),
            Panel::Threads => Some(step(&mut r.thread_cur, threads_len, &key, g, page)),
            Panel::Diff => {
                let (mut cur, len) = r.view().map_or((0, 0), |v| (v.cursor, v.len()));
                let s = step(&mut cur, len, &key, g, page);
                if let (Step::Moved, Some(v)) = (&s, r.view_mut()) {
                    v.cursor = cur;
                }
                Some(s)
            }
        };
        match nav {
            Some(Step::Moved) => {
                if r.focus == Panel::Files {
                    r.ensure_diff(&sp);
                }
                return;
            }
            Some(Step::G) => {
                self.pending_g = true;
                return;
            }
            _ => {}
        }

        let cycle = |r: &Review, fwd: bool| side_cycle(r.focus, r.last_left, fwd);
        let diff = r.focus == Panel::Diff;
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc => {
                if r.search.take().is_none() {
                    if diff && r.zoom {
                        r.zoom = false;
                    } else if diff {
                        r.focus = r.last_left;
                    } else if r.focus == Panel::Files && !r.filter.is_empty() {
                        r.set_filter(String::new());
                    } else {
                        self.go_select();
                    }
                }
            }
            KeyCode::Char('z' | '+') => {
                r.zoom = !r.zoom;
                if r.zoom && r.focus != Panel::Comments {
                    r.focus = Panel::Diff;
                }
            }
            KeyCode::Char(c @ ('J' | 'K')) if diff => {
                r.step_file(c == 'J');
                r.ensure_diff(&sp);
            }
            KeyCode::Char('?') => self.modal = Some(Modal::Help { scroll: 0 }),
            KeyCode::Char('i') => self.modal = Some(Modal::Info { scroll: 0 }),
            KeyCode::Char('S') => self.modal = Some(Modal::Input {
                title: "Search all PR content (files, description and threads)".into(),
                kind: InputKind::ContentSearch,
                area: TextArea::default(),
            }),
            KeyCode::Char('R') => {
                r.info("Refreshing…");
                self.reload();
            }
            KeyCode::Char('o') => {
                if let Some(pr) = r.pr.ready().filter(|p| !p.web_url.is_empty()) {
                    let _ = open::that(&pr.web_url);
                }
            }
            KeyCode::Char('v') => self.modal = Some(Modal::Vote(2)),
            KeyCode::Char('C') => {
                self.modal = Some(Modal::Input {
                    title: format!("New comment on PR #{}", r.id),
                    kind: InputKind::Comment(None),
                    area: TextArea::default(),
                })
            }
            KeyCode::Tab if diff => r.focus = if r.active_threads().is_empty() { r.last_left } else { Panel::Comments },
            KeyCode::BackTab if diff => r.focus = r.last_left,
            KeyCode::Tab | KeyCode::Char('l') | KeyCode::Right if !diff => r.focus = cycle(r, true),
            KeyCode::BackTab | KeyCode::Char('h') | KeyCode::Left if !diff => r.focus = cycle(r, false),
            KeyCode::Char('h') | KeyCode::Left => r.focus = r.last_left,
            KeyCode::Char('0') => r.focus = Panel::Diff,
            KeyCode::Char('1') => r.focus = Panel::Files,
            KeyCode::Char('2') => r.focus = Panel::Commits,
            KeyCode::Char('3') => r.focus = Panel::Threads,
            KeyCode::Char('4') => r.focus_comments(),
            KeyCode::Char('t') => r.toggle_inline(),
            KeyCode::Char('`') => {
                r.tree = !r.tree;
                r.cursor_dir = None;
                r.reveal();
            }
            KeyCode::Char('f') if diff || r.focus == Panel::Files => match r.code_target_here() {
                Ok(t) => r.start_code(&sp, t, "Opening file…"),
                Err(e) => r.error(e),
            },
            KeyCode::Char('F') => self.prompt_repo_search(),
            KeyCode::Char('[') if !diff => r.focus = cycle(r, false),
            KeyCode::Char(']') if !diff => r.focus = cycle(r, true),
            KeyCode::Char('[') => r.change(false),
            KeyCode::Char(']') => r.change(true),
            KeyCode::Char('s') => {
                r.mode = if r.mode == DiffMode::Side { DiffMode::Unified } else { DiffMode::Side };
                r.sync_mode(r.diff_w);
                if r.mode == DiffMode::Side && r.eff == DiffMode::Unified {
                    r.info("Terminal too narrow for side-by-side; showing unified");
                }
            }
            KeyCode::Char('H') if diff => r.preferred_side = Side::Left,
            KeyCode::Char('L') if diff => r.preferred_side = Side::Right,
            KeyCode::Char('/') if r.focus == Panel::Files => r.filtering = true,
            KeyCode::Char('/') if diff => {
                self.modal = Some(Modal::Input {
                    title: "Search in diff".into(),
                    kind: InputKind::Search(Panel::Diff),
                    area: TextArea::new(r.search.as_ref().map_or("", |s| &s.query)),
                });
            }
            KeyCode::Char('n') => {
                r.search_step(true, false);
                r.reveal();
            }
            KeyCode::Char('N') => {
                r.search_step(false, false);
                r.reveal();
            }
            KeyCode::Char('c') if diff => match cursor_anchor(r) {
                Ok(a) => {
                    self.modal = Some(Modal::Input {
                        title: format!("Comment on {}:{} ({:?} side)", a.0.path, a.0.line, a.0.side),
                        kind: InputKind::Comment(Some(a)),
                        area: TextArea::default(),
                    })
                }
                Err(e) => r.error(e),
            },
            KeyCode::Char('r') | KeyCode::Char('x') | KeyCode::Enter if r.focus == Panel::Threads || diff => {
                let idxs: Vec<usize> = if diff { r.threads_at_cursor() } else { vec![r.thread_cur] };
                let Some(ts) = r.threads.ready() else { return };
                let ids: Vec<u64> = idxs.iter().filter_map(|&i| ts.get(i)).map(|t| t.id).collect();
                if ids.is_empty() {
                    if key.code == KeyCode::Enter && r.focus == Panel::Threads {
                        return;
                    }
                    if key.code == KeyCode::Enter && diff {
                        match r.code_target_here() {
                            Ok(t) => r.start_code(&sp, t, "Opening file…"),
                            Err(e) => r.error(e),
                        }
                        return;
                    }
                    return r.error("No thread here");
                }
                match key.code {
                    KeyCode::Enter => {
                        if !diff {
                            r.jump_to_thread(r.thread_cur, &sp);
                        }
                        self.modal = Some(Modal::Thread { ids, idx: 0, scroll: 0 });
                    }
                    KeyCode::Char('r') => self.modal = Some(reply_input(ids[0])),
                    _ => self.modal = confirm_status(r, ids[0]),
                }
            }
            KeyCode::Enter if r.focus == Panel::Files => {
                match r.cursor_dir.clone() {
                    Some(dir) => r.toggle_dir(&dir),
                    None => {
                        r.close_code();
                        r.focus = Panel::Diff;
                    }
                }
            }
            KeyCode::Enter if r.focus == Panel::Commits => {
                r.set_scope(if r.commit_cur == 0 { None } else { Some(r.commit_cur - 1) });
                r.ensure_diff(&sp);
                r.focus = Panel::Files;
            }
            KeyCode::Char('e') => match nav_ctx(r, false) {
                Ok(c) => self.confirm_nav(c),
                Err(e) => r.error(e),
            },
            KeyCode::Char(c @ ('d' | 'r')) if diff && g && !ctrl => {
                let kind = if c == 'd' { SymKind::Definition } else { SymKind::References };
                match diff_symbols(r) {
                    Ok((mut req, ids)) => {
                        req.kind = kind;
                        self.pick_symbol(req, ids);
                    }
                    Err(e) => r.error(e),
                }
            }
            _ => {}
        }
    }

    fn run_nav(&mut self, ctx: NavCtx) {
        self.busy = true;
        let (repo_path, repo) = (self.repo_path.clone(), self.sp.repo.clone());
        self.msg = Some(Note { text: "Preparing checkout…".into(), error: false });
        self.sp.task(move || {
            let res = (|| {
                let co = nav::find_checkout(&repo, repo_path.as_deref())?;
                let wt = nav::worktree_at(&co, &ctx.commit)?;
                let path = wt.join(&ctx.path).canonicalize()
                    .map_err(|_| nav::NavError::Other("File unavailable in the safe snapshot (symlinks and submodules are excluded).".into()))?;
                if !path.starts_with(wt.canonicalize().map_err(|e| nav::NavError::Other(e.to_string()))?) {
                    return Err(nav::NavError::Other("File is outside the snapshot.".into()));
                }
                match nav::multiplexer() {
                    Some(mux) => nav::open_in_pane(mux, &wt, &path, ctx.line).map(|()| None),
                    None => Ok(Some((path, ctx.line))),
                }
            })();
            Ev::Nav(res.map_err(|e: nav::NavError| e.to_string()))
        });
    }

    pub(super) fn confirm_nav(&mut self, ctx: NavCtx) {
        self.modal = Some(Modal::Confirm {
            text: "Open PR content in your editor?\nEditors and language servers may execute project code or configuration.\nContinue only if you trust this PR. Your checkout is never modified.".into(),
            action: Action::Navigate { ctx },
        });
    }

    fn modal_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let Some(modal) = self.modal.take() else { return };
        self.modal = match modal {
            Modal::Help { mut scroll } => match key.code {
                KeyCode::Esc | KeyCode::Char('q' | '?') => None,
                KeyCode::Char('j') | KeyCode::Down => {
                    scroll = scroll.saturating_add(1);
                    Some(Modal::Help { scroll })
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    scroll = scroll.saturating_sub(1);
                    Some(Modal::Help { scroll })
                }
                KeyCode::PageDown => Some(Modal::Help { scroll: scroll.saturating_add(10) }),
                KeyCode::PageUp => Some(Modal::Help { scroll: scroll.saturating_sub(10) }),
                _ => Some(Modal::Help { scroll }),
            },
            Modal::Matches { query, hits, mut sel } => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => None,
                KeyCode::Char('j' | 'n') | KeyCode::Down => {
                    sel = sel.saturating_add(1).min(hits.len().saturating_sub(1));
                    Some(Modal::Matches { query, hits, sel })
                }
                KeyCode::Char('k' | 'N') | KeyCode::Up => {
                    Some(Modal::Matches { query, hits, sel: sel.saturating_sub(1) })
                }
                KeyCode::Enter => hits.get(sel).cloned().and_then(|hit| self.open_content_hit(hit)),
                _ => Some(Modal::Matches { query, hits, sel }),
            },
            Modal::Info { mut scroll } => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => None,
                KeyCode::Char('j') | KeyCode::Down => { scroll = scroll.saturating_add(1); Some(Modal::Info { scroll }) }
                KeyCode::Char('k') | KeyCode::Up => { scroll = scroll.saturating_sub(1); Some(Modal::Info { scroll }) }
                _ => Some(Modal::Info { scroll }),
            },
            Modal::Input { title, kind, mut area } => match key.code {
                KeyCode::Esc => None,
                KeyCode::Enter if !kind.multiline() || alt => self.submit(kind, area),
                KeyCode::Char('s') if ctrl && kind.multiline() => self.submit(kind, area),
                _ => {
                    area.handle(key, kind.multiline());
                    Some(Modal::Input { title, kind, area })
                }
            },
            Modal::Confirm { text, action } => match key.code {
                KeyCode::Char('y') | KeyCode::Enter => {
                    self.execute(action);
                    None
                }
                KeyCode::Char('n') | KeyCode::Esc | KeyCode::Char('q') => None,
                _ => Some(Modal::Confirm { text, action }),
            },
            Modal::Vote(mut sel) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => None,
                KeyCode::Char('j') | KeyCode::Down => Some(Modal::Vote((sel + 1).min(Vote::ALL.len() - 1))),
                KeyCode::Char('k') | KeyCode::Up => Some(Modal::Vote(sel.saturating_sub(1))),
                KeyCode::Enter => {
                    sel = sel.min(Vote::ALL.len() - 1);
                    let v = Vote::ALL[sel];
                    let id = self.review().map_or(0, |r| r.id);
                    Some(Modal::Confirm {
                        text: format!("Cast vote \"{}\" on PR #{id}?\nThe latest revision is checked first.", v.label()),
                        action: Action::Vote(v),
                    })
                }
                _ => Some(Modal::Vote(sel)),
            },
            Modal::Pick { items, mut sel, req } => match key.code {
                _ if items.is_empty() => None,
                KeyCode::Esc | KeyCode::Char('q') => None,
                KeyCode::Char('j') | KeyCode::Down => {
                    sel = (sel + 1).min(items.len() - 1);
                    Some(Modal::Pick { items, sel, req })
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    sel = sel.saturating_sub(1);
                    Some(Modal::Pick { items, sel, req })
                }
                KeyCode::Enter => {
                    let col = items[sel].0;
                    self.run_symbol(SymReq { col, ..req });
                    None
                }
                _ => Some(Modal::Pick { items, sel, req }),
            },
            Modal::Hits { title, hits, mut sel, checkout, ctx, side } => {
                let last = hits.len().saturating_sub(1);
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => None,
                    KeyCode::Enter => {
                        if let Some(hit) = hits.get(sel).cloned() {
                            self.open_nav_hit(hit, checkout, ctx, side);
                        }
                        None
                    }
                    code => {
                        sel = match code {
                            KeyCode::Char('j' | 'n') | KeyCode::Down => (sel + 1).min(last),
                            KeyCode::Char('k' | 'N') | KeyCode::Up => sel.saturating_sub(1),
                            KeyCode::PageDown => (sel + 20).min(last),
                            KeyCode::PageUp => sel.saturating_sub(20),
                            _ => sel,
                        };
                        Some(Modal::Hits { title, hits, sel, checkout, ctx, side })
                    }
                }
            }
            Modal::Thread { ids, mut idx, mut scroll } => {
                let n = ids.len();
                if n == 0 || idx >= n { return; }
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => None,
                    KeyCode::Char('j') | KeyCode::Down => {
                        scroll = scroll.saturating_add(1);
                        Some(Modal::Thread { ids, idx, scroll })
                    }
                    KeyCode::Char('k') | KeyCode::Up => {
                        scroll = scroll.saturating_sub(1);
                        Some(Modal::Thread { ids, idx, scroll })
                    }
                    KeyCode::Char('n') | KeyCode::Tab => {
                        idx = (idx + 1) % n;
                        Some(Modal::Thread { ids, idx, scroll: 0 })
                    }
                    KeyCode::Char('p') | KeyCode::BackTab => {
                        idx = (idx + n - 1) % n;
                        Some(Modal::Thread { ids, idx, scroll: 0 })
                    }
                    KeyCode::Char('r') => Some(reply_input(ids[idx])),
                    KeyCode::Char('x') => match self.review().and_then(|r| confirm_status(r, ids[idx])) {
                        Some(m) => Some(m),
                        None => Some(Modal::Thread { ids, idx, scroll }),
                    },
                    _ => Some(Modal::Thread { ids, idx, scroll }),
                }
            }
        };
    }

    fn submit(&mut self, kind: InputKind, area: TextArea) -> Option<Modal> {
        let text = area.text();
        match kind {
            InputKind::OrgName => {
                let name = text.trim().to_string();
                if name.is_empty() {
                    return Some(Modal::Input { title: "Organization name".into(), kind, area });
                }
                self.sp.repo = RepoRef { org: name, ..Default::default() };
                self.change_stage(Stage::Project);
                None
            }
            InputKind::ContentSearch => {
                let query = text.trim().to_string();
                if !query.is_empty() { self.search_content(query); }
                None
            }
            InputKind::RepoSearch => {
                let query = text.trim().to_string();
                if !query.is_empty() { self.run_repo_search(query); }
                None
            }
            InputKind::Filter(f) => {
                *self.select.filter_mut(f) = text.trim().to_string();
                self.select.cursor = 0;
                None
            }
            InputKind::Search(panel) => {
                if let Screen::Review(r) = &mut self.screen {
                    let q = text.trim().to_string();
                    if q.is_empty() {
                        r.search = None;
                    } else {
                        r.search = Some(Search { query: q, panel });
                        r.search_step(true, true);
                    }
                }
                None
            }
            InputKind::Comment(anchor) => {
                if area.is_blank() {
                    return None;
                }
                let target = anchor.as_ref().map_or("PR".to_string(), |a| format!("{}:{}", a.0.path, a.0.line));
                Some(Modal::Confirm {
                    text: format!("Post comment on {target}?\n\n{text}"),
                    action: Action::Comment { text, anchor },
                })
            }
            InputKind::Reply(thread) => {
                if area.is_blank() {
                    return None;
                }
                Some(Modal::Confirm {
                    text: format!("Post reply to thread #{thread}?\n\n{text}"),
                    action: Action::Reply { thread, text },
                })
            }
        }
    }

    fn execute(&mut self, action: Action) {
        if let Action::Navigate { ctx } = action {
            self.run_nav(ctx);
            return;
        }
        let Screen::Review(r) = &mut self.screen else { return };
        let id = r.id;
        let rev = r.rev.ready().cloned();
        if rev.is_none() {
            return r.error("Revision not loaded yet");
        }
        self.busy = true;
        match action {
            Action::Vote(v) => {
                let Some(known) = rev else { return r.error("Revision not loaded yet") };
                self.sp.action(move |b, repo| {
                    let latest = match b.latest_revision(repo, id) {
                        Ok(l) => l,
                        Err(e) => return Ev::Failed(format!("Could not verify the latest revision: {e:#}")),
                    };
                    if latest != known {
                        return Ev::Stale(format!(
                            "PR changed since you opened it (iteration {} → {}); reloaded. Review the new changes and vote again.",
                            known.iteration, latest.iteration
                        ));
                    }
                    match b.vote(repo, id, v) {
                        Ok(()) => match b.latest_revision(repo, id) {
                            Ok(after) if after == known => Ev::Done(format!("Voted: {}", v.label())),
                            Ok(_) => Ev::Stale("Vote was recorded, but the PR changed during submission. Review the refreshed revision and reconsider your vote.".into()),
                            Err(_) => Ev::Stale("Vote was recorded, but its revision could not be rechecked. Refresh and verify your vote.".into()),
                        },
                        Err(e) => Ev::Failed(format!("Vote failed: {e:#}")),
                    }
                });
            }
            Action::Comment { text, anchor } => {
                let Some(rev) = rev else { return r.error("Revision not loaded yet") };
                self.sp.action(move |b, repo| {
                    if anchor.is_some() {
                        match b.latest_revision(repo, id) {
                            Ok(latest) if latest == rev => {}
                            Ok(_) => return Ev::Stale("PR changed before the inline comment was posted; review the refreshed revision and comment again.".into()),
                            Err(e) => return Ev::Failed(format!("Could not verify the comment revision: {e:#}")),
                        }

                    }
                    match b.create_thread(repo, id, &text, anchor.as_ref().map(|(a, f)| (a, f)), &rev) {
                        Ok(()) => Ev::Done("Comment posted".into()),
                        Err(e) => Ev::Failed(format!("Comment failed: {e:#}")),
                    }
                });
            }
            Action::Reply { thread, text } => self.sp.action(move |b, repo| match b.reply(repo, id, thread, &text) {
                Ok(()) => Ev::Done("Reply posted".into()),
                Err(e) => Ev::Failed(format!("Reply failed: {e:#}")),
            }),
            Action::Status { thread, status } => {
                self.sp.action(move |b, repo| match b.set_thread_status(repo, id, thread, status) {
                    Ok(()) => Ev::Done("Thread status updated".into()),
                    Err(e) => Ev::Failed(format!("Status change failed: {e:#}")),
                })
            }
            Action::Navigate { .. } => unreachable!(),
        }
    }
}

pub(super) fn reply_input(thread: u64) -> Modal {
    Modal::Input {
        title: format!("Reply to thread #{thread}"),
        kind: InputKind::Reply(thread),
        area: TextArea::default(),
    }
}

pub(super) fn confirm_status(r: &Review, thread: u64) -> Option<Modal> {
    let t = r.threads.ready()?.iter().find(|t| t.id == thread)?;
    if t.status == ThreadStatus::Unknown {
        return None;
    }
    let (status, verb) = if t.status.is_resolved() {
        (ThreadStatus::Active, "Reactivate")
    } else {
        (ThreadStatus::Fixed, "Resolve")
    };
    Some(Modal::Confirm { text: format!("{verb} thread #{thread}?"), action: Action::Status { thread, status } })
}

/// Anchor of the cursor line against the reviewed revision (whole-PR scope only).
fn cursor_anchor(r: &Review) -> Result<(Anchor, ChangedFile), String> {
    if r.scope.is_some() {
        return Err("Comments anchor to the reviewed revision: select \"Whole PR\" in Commits first".into());
    }
    let file = r.current_file().ok_or("No file selected")?;
    let line = r.cursor_line().ok_or("Move the cursor to a code line to comment")?;
    Ok((Anchor { path: file.path.clone(), side: line.side, line: line.number }, file))
}

fn nav_ctx(r: &Review, need_line: bool) -> Result<NavCtx, String> {
    let file = r.current_file().ok_or("No file selected")?;
    let cl = if r.focus == Panel::Diff { r.cursor_line() } else { None };
    if need_line && cl.is_none() {
        return Err("Move the cursor to a code line first".into());
    }
    let side = cl.as_ref().map_or(if file.kind == ChangeKind::Delete { Side::Left } else { Side::Right }, |c| c.side);
    let commit = match (r.scope_commit(), side) {
        (None, Side::Right) => r.rev.ready().map(|v| v.source_commit.clone()),
        (None, Side::Left) => r.rev.ready().map(|v| v.base_commit.clone()),
        (Some(c), Side::Right) => Some(c.id.clone()),
        (Some(c), Side::Left) => r.commit_files.get(&c.id).and_then(|l| l.ready()).and_then(|c| c.parent.clone()),
    }
    .ok_or("The revision for this side is not available")?;
    let path = if side == Side::Left { file.old_path.clone().unwrap_or(file.path.clone()) } else { file.path.clone() };
    Ok(NavCtx { commit, path, line: cl.map_or(1, |c| c.number) })
}


impl App {
    pub fn show_error(&mut self, text: String) {
        self.msg = Some(Note { text, error: true });
    }

    fn search_content(&mut self, query: String) {
        let Some(r) = self.review() else { return };
        let (Some(rev), Some(files)) = (r.rev.ready().cloned(), r.files.ready().cloned()) else {
            return self.show_error("Wait for the PR revision to load.".into());
        };
        let mut hits = Vec::new();
        if let Some(pr) = r.pr.ready() {
            for line in std::iter::once(pr.title.as_str()).chain(pr.description.lines()) {
                if smart_contains(line, &query) {
                    hits.push(ContentHit { target: ContentTarget::Info, preview: format!("PR: {line}") });
                }
            }
        }
        if let Some(threads) = r.threads.ready() {
            for t in threads {
                for line in t.comments.iter().flat_map(|c| c.content.lines()) {
                    if smart_contains(line, &query) {
                        hits.push(ContentHit { target: ContentTarget::Thread(t.id), preview: format!("Thread #{}: {line}", t.id) });
                    }
                }
            }
        }
        hits.truncate(1000);
        self.busy = true;
        self.msg = Some(Note { text: "Searching PR content...".into(), error: false });
        self.sp.action(move |b, repo| {
            let result = (|| {
                for file in files {
                    let mut seen = std::collections::HashSet::new();
                    for side in [Side::Right, Side::Left] {
                        if hits.len() >= 1000 { break; }
                        let (path, commit) = match side {
                            Side::Right if file.kind != ChangeKind::Delete => (&file.path, &rev.source_commit),
                            Side::Left if file.kind != ChangeKind::Add => (file.old_path.as_ref().unwrap_or(&file.path), &rev.base_commit),
                            _ => continue,
                        };
                        if let Blob::Text(text) = b.file_content(repo, path, commit)? {
                            for (i, line) in text.lines().enumerate() {
                                if hits.len() >= 1000 { break; }
                                if smart_contains(line, &query) && seen.insert((i, line.to_string())) {
                                    hits.push(ContentHit {
                                        target: ContentTarget::File(Anchor { path: file.path.clone(), side, line: i as u32 + 1 }),
                                        preview: format!("{path}:{} ({side:?}): {line}", i + 1),
                                    });
                                }
                            }
                        }
                    }
                    if hits.len() >= 1000 { break; }
                }
                Ok((query, hits))
            })();
            Ev::Content(result)
        });
    }

    fn open_content_hit(&mut self, hit: ContentHit) -> Option<Modal> {
        match hit.target {
            ContentTarget::Info => Some(Modal::Info { scroll: 0 }),
            ContentTarget::Thread(id) => Some(Modal::Thread { ids: vec![id], idx: 0, scroll: 0 }),
            ContentTarget::File(anchor) => {
                let sp = self.sp.clone();
                let Screen::Review(r) = &mut self.screen else { return None };
                r.set_scope(None);
                let i = r.file_list()?.iter().position(|f| f.path == anchor.path)?;
                r.file_cur = i;
                r.cursor_dir = None;
                r.reveal();
                let key = r.key_for(&r.current_file()?);
                if r.full_files.insert(key.clone()) {
                    r.views.remove(&key);
                }
                r.jump = Some((key, anchor.side, anchor.line));
                r.focus = Panel::Diff;
                r.ensure_diff(&sp);
                r.apply_jump();
                None
            }
        }
    }
}
