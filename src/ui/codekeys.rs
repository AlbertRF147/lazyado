//! Keys for the code view and the comments panel, and the actions behind code navigation.

use std::path::PathBuf;
use std::sync::Arc;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::app::*;
use super::code::{self, CodeCtx, Hit, SymKind, SymReq};
use super::state::*;
use super::text::TextArea;
use crate::model::*;
use crate::nav;

const SIDE: [Panel; 3] = [Panel::Files, Panel::Commits, Panel::Threads];

/// Previous/next side panel, as `h`/`l` do in lazygit.
pub fn side_cycle(focus: Panel, last_left: Panel, forward: bool) -> Panel {
    match SIDE.iter().position(|p| *p == focus) {
        Some(i) => SIDE[(i + if forward { 1 } else { 2 }) % 3],
        None => last_left,
    }
}

/// The diff cursor line as a symbol request, with the identifiers it offers.
pub fn diff_symbols(r: &Review) -> Result<(SymReq, Vec<(u32, String)>), String> {
    let line = r.cursor_line().ok_or("Move the cursor to a code line first")?;
    let t = r.code_target_here()?;
    let commit = t.ctx.commit(t.side).cloned().ok_or("The revision for this side is not available")?;
    let ids = nav::identifiers(&line.text);
    if ids.is_empty() {
        return Err("No identifier on this line".into());
    }
    let req = SymReq { kind: SymKind::Definition, ctx: t.ctx, side: t.side, commit, path: t.path, line: t.line, col: 0 };
    Ok((req, ids))
}

impl Review {
    pub fn toggle_inline(&mut self) {
        self.inline = !self.inline;
        self.info(if self.inline { "Inline comments shown" } else { "Inline comments hidden" });
    }

    pub fn focus_comments(&mut self) {
        if self.focus != Panel::Comments {
            self.comments_src = if self.focus == Panel::Threads { Panel::Threads } else { Panel::Diff };
        }
        if self.active_threads().is_empty() {
            self.info("No comments here: put the cursor on a commented line or pick a thread");
        } else {
            self.focus = Panel::Comments;
        }
    }
}

impl App {
    /// Returns false for keys the general handler should process.
    pub(super) fn code_key(&mut self, key: KeyEvent, g: bool) -> bool {
        let Screen::Review(r) = &mut self.screen else { return false };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = (r.diff_h / 2).max(1);
        let Some(history) = &mut r.code else { return false };
        if ctrl && matches!(key.code, KeyCode::Char('o' | 'n')) {
            let moved = if key.code == KeyCode::Char('o') { history.back() } else { history.forward() };
            if !moved {
                r.info("No more history");
            }
            return true;
        }
        let v = history.cur_mut();
        let mut cur = v.cursor;
        // `gd` is a definition request, not a movement
        if !(g && matches!(key.code, KeyCode::Char('d' | 'r'))) {
            match step(&mut cur, v.lines.len(), &key, g, page) {
                Step::Moved => {
                    v.set_line(cur);
                    return true;
                }
                Step::G => {
                    self.pending_g = true;
                    return true;
                }
                Step::No => {}
            }
        }

        match key.code {
            KeyCode::Char(c @ ('d' | 'r')) if g => {
                if v.idents().is_empty() {
                    r.error("No identifier on this line");
                    return true;
                }
                let req = SymReq {
                    kind: if c == 'd' { SymKind::Definition } else { SymKind::References },
                    ctx: v.ctx.clone(),
                    side: v.side,
                    commit: v.commit.clone(),
                    path: v.path.clone(),
                    line: v.number(),
                    col: v.col as u32,
                };
                self.run_symbol(req);
            }
            KeyCode::Char('w') => v.move_col(true),
            KeyCode::Char('b') => v.move_col(false),
            KeyCode::Char(c @ ('[' | ']')) => {
                if !v.change(c == ']') {
                    r.info("No more changes in this file");
                }
            }
            KeyCode::Char('D') => history.show_removed = !history.show_removed,
            KeyCode::Char('f') => r.close_code(),
            KeyCode::Esc => {
                if r.search.take().is_none() && !history.back() {
                    r.close_code();
                }
            }
            KeyCode::Char('/') => {
                self.modal = Some(Modal::Input {
                    title: "Search in file".into(),
                    kind: InputKind::Search(Panel::Diff),
                    area: TextArea::new(r.search.as_ref().map_or("", |s| &s.query)),
                });
            }
            KeyCode::Char(c @ ('n' | 'N')) => r.search_step(c == 'n', false),
            KeyCode::Char('c') => match r.code_anchor() {
                Ok(a) => {
                    self.modal = Some(Modal::Input {
                        title: format!("Comment on {}:{} ({:?} side)", a.0.path, a.0.line, a.0.side),
                        kind: InputKind::Comment(Some(a)),
                        area: TextArea::default(),
                    })
                }
                Err(e) => r.error(e),
            },
            KeyCode::Char('r' | 'x') | KeyCode::Enter => {
                let Some(ts) = r.threads.ready() else { return true };
                let ids: Vec<u64> = r.code_threads().iter().filter_map(|&i| ts.get(i)).map(|t| t.id).collect();
                match (ids.first(), key.code) {
                    (None, _) => r.info("No thread on this line"),
                    (Some(_), KeyCode::Enter) => self.modal = Some(Modal::Thread { ids, idx: 0, scroll: 0 }),
                    (Some(&id), KeyCode::Char('r')) => self.modal = Some(reply_input(id)),
                    (Some(&id), _) => self.modal = confirm_status(r, id),
                }
            }
            KeyCode::Char('e') => {
                let ctx = NavCtx { commit: v.commit.clone(), path: v.path.clone(), line: v.number() };
                self.confirm_nav(ctx);
            }
            // diff-only keys do nothing here
            KeyCode::Char('s' | 'H' | 'L') => {}
            _ => return false,
        }
        true
    }

    /// Returns false for keys the general handler should process.
    pub(super) fn comments_key(&mut self, key: KeyEvent, g: bool) -> bool {
        let Screen::Review(r) = &mut self.screen else { return false };
        let n = r.active_threads().len();
        let mut cur = r.cscroll;
        match step(&mut cur, usize::from(u16::MAX), &key, g, 8) {
            Step::Moved => {
                // the upper bound depends on the wrapped text and is applied when drawing
                r.cscroll = cur;
                return true;
            }
            Step::G => {
                self.pending_g = true;
                return true;
            }
            Step::No => {}
        }
        let current = r.current_thread().map(|t| t.id);
        match key.code {
            KeyCode::Char(c @ ('[' | ']' | 'n' | 'N')) if n > 0 => {
                let fwd = matches!(c, ']' | 'n');
                r.comment_idx = (r.comment_idx.min(n - 1) + if fwd { 1 } else { n - 1 }) % n;
                r.cscroll = usize::MAX;
            }
            KeyCode::Enter => {
                if let Some(id) = current {
                    self.modal = Some(Modal::Thread { ids: vec![id], idx: 0, scroll: 0 });
                }
            }
            KeyCode::Char('r') => self.modal = current.map(reply_input),
            KeyCode::Char('x') => self.modal = current.and_then(|id| confirm_status(r, id)),
            KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left | KeyCode::BackTab => r.focus = r.comments_src,
            KeyCode::Tab => r.focus = r.last_left,
            _ => return false,
        }
        true
    }

    pub(super) fn pick_symbol(&mut self, mut req: SymReq, ids: Vec<(u32, String)>) {
        if let [(col, _)] = ids[..] {
            req.col = col;
            self.run_symbol(req);
        } else {
            self.modal = Some(Modal::Pick { items: ids, sel: 0, req });
        }
    }

    pub(super) fn run_symbol(&mut self, req: SymReq) {
        let repo_path = self.repo_path.clone();
        let sp = self.sp.clone();
        let Screen::Review(r) = &mut self.screen else { return };
        r.nav_gen += 1;
        let gen_ = r.nav_gen;
        r.working = Some(match req.kind {
            SymKind::Definition => "Finding definition…".into(),
            SymKind::References => "Finding references…".into(),
        });
        sp.run(move |b, repo| Ev::Code(gen_, code::run_symbol(b, repo, repo_path.as_deref(), req)));
    }

    pub(super) fn prompt_repo_search(&mut self) {
        self.modal = Some(Modal::Input {
            title: "Search the whole repository (needs a local clone)".into(),
            kind: InputKind::RepoSearch,
            area: TextArea::default(),
        });
    }

    pub(super) fn run_repo_search(&mut self, query: String) {
        let repo_path = self.repo_path.clone();
        let sp = self.sp.clone();
        let Screen::Review(r) = &mut self.screen else { return };
        let side = r.code.as_ref().map_or(Side::Right, |c| c.cur().side);
        let Some(ctx) = r.code_ctx() else { return r.error("The revision is not loaded yet") };
        let Some(commit) = ctx.commit(side).cloned() else { return r.error("This side has no revision") };
        r.nav_gen += 1;
        let gen_ = r.nav_gen;
        r.working = Some("Searching repository…".into());
        sp.run(move |b, repo| {
            Ev::Code(gen_, code::run_search(b, repo, repo_path.as_deref(), ctx, side, &commit, &query))
        });
    }

    pub(super) fn open_nav_hit(&mut self, hit: Hit, checkout: Option<PathBuf>, ctx: Arc<CodeCtx>, side: Side) {
        let sp = self.sp.clone();
        let Screen::Review(r) = &mut self.screen else { return };
        r.nav_gen += 1;
        let gen_ = r.nav_gen;
        r.working = Some("Opening file…".into());
        sp.run(move |b, repo| Ev::Code(gen_, code::open_hit(b, repo, &ctx, side, checkout, &hit)));
    }
}
