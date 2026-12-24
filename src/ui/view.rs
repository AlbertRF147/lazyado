use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph, Wrap};
use unicode_width::UnicodeWidthChar;

use super::app::{App, InputKind, Modal, Screen};
use super::state::*;
use super::{codeview, comments, style, tree};
use crate::diff::{DiffLine, RowKind};
use crate::highlight::Token;
use crate::model::*;

const FOCUS: Color = Color::Green;
const SEL_BG: Color = Color::Rgb(45, 55, 90);
const CUR_BG: Color = Color::Rgb(60, 60, 95);
const RED_BG: Color = Color::Rgb(105, 30, 30);
const GREEN_BG: Color = Color::Rgb(30, 85, 30);
const ADD_BG: Color = Color::Rgb(16, 38, 18);
const DEL_BG: Color = Color::Rgb(44, 18, 18);

pub fn draw(f: &mut Frame, app: &mut App) {
    if let Screen::Review(r) = &mut app.screen
        && matches!(r.focus, Panel::Files | Panel::Commits | Panel::Threads)
    {
        // focusing a side panel leaves full screen
        r.zoom = false;
    }
    let head_h = match &app.screen {
        Screen::Review(r) if r.zoom => 0,
        Screen::Review(_) => 2,
        Screen::Select => 1,
    };
    let [head, main, foot] = Layout::vertical([Constraint::Length(head_h), Constraint::Min(1), Constraint::Length(1)]).areas(f.area());
    let App { screen, select, modal, msg, sp, .. } = app;
    let hint = match screen {
        Screen::Select => {
            let repo = &sp.repo;
            let scope = [&repo.org, &repo.project, &repo.repo].iter().filter(|s| !s.is_empty()).map(|s| s.as_str()).collect::<Vec<_>>().join(" / ");
            f.render_widget(Paragraph::new(Line::from(vec![" lazyado ".black().on_green(), format!(" {scope}").into()])), head);
            draw_select(f, select, main);
            select_hints(select.stage)
        }
        Screen::Review(r) => {
            draw_review(f, r, head, main);
            if r.filtering {
                "type to filter: name, path or .ext · ↑/↓ select · Enter keep · Esc clear · ^u empty".into()
            } else if r.zoom {
                format!("z/Esc leave full screen · J/K next/prev file · {}", review_hints(r.focus, r.scope.is_some(), r.code.is_some()))
            } else {
                review_hints(r.focus, r.scope.is_some(), r.code.is_some())
            }
        }
    };
    let line = match msg.as_ref().or(match screen {
        Screen::Review(r) => r.note.as_ref(),
        _ => None,
    }) {
        Some(n) if n.error => Line::from(format!(" {}", n.text)).red().bold(),
        Some(n) => Line::from(format!(" {}", n.text)).yellow(),
        None => Line::from(format!(" {hint}")).dark_gray(),
    };
    f.render_widget(Paragraph::new(line), foot);
    if let Some(m) = modal {
        draw_modal(f, m, screen, select);
    }
}

fn select_hints(stage: Stage) -> String {
    match stage {
        Stage::Pr => "j/k move · Enter open · / title · a author · r reviewer · s status · c clear · o browser · R refresh · Esc back · ? help · q quit".into(),
        _ => "j/k move · Enter select · / filter · R refresh · Esc back · ? help · q quit".into(),
    }
}

fn review_hints(focus: Panel, commit: bool, code: bool) -> String {
    let base = match focus {
        Panel::Files => "h/l panel · Enter diff/fold · f file · / filter · z full screen · ` tree",
        Panel::Commits => "h/l panel · j/k move · Enter select scope",
        Panel::Threads => "h/l panel · Enter read · 4 comments · r reply · x resolve",
        Panel::Comments => "j/k scroll · [ ] thread · r reply · x resolve · Esc back",
        Panel::Diff if code => "w/b symbol · gd def · gr refs · [ ] change · ^o back · D removed · / find · Esc close",
        Panel::Diff if commit => "h back · z full · J/K file · Enter/f open · [ ] change · s split · gd def · gr refs",
        Panel::Diff => "h back · z full · J/K file · Enter/f open · [ ] change · s split · gd · gr · c comment",
    };
    format!("{base} · F repo search · t comments · ? help · q quit")
}

fn block(title: String, focused: bool) -> Block<'static> {
    let b = Block::bordered().title(title);
    if focused { b.border_style(Style::new().fg(FOCUS).bold()).title_style(Style::new().fg(FOCUS).bold()) } else { b }
}

fn list_state(cur: usize) -> ListState {
    ListState::default().with_selected(Some(cur))
}

fn hl(focused: bool) -> Style {
    if focused { Style::new().bg(SEL_BG).bold() } else { Style::new().bg(Color::Rgb(35, 35, 45)) }
}

fn msg_line(text: &str, err: bool) -> Paragraph<'static> {
    Paragraph::new(text.to_string()).style(if err { Style::new().red() } else { Style::new().dark_gray() }).wrap(Wrap { trim: false })
}

// ---- selection screens ----

fn draw_select(f: &mut Frame, s: &Select, area: Rect) {
    let title = match s.stage {
        Stage::Org => "Organizations",
        Stage::Project => "Projects",
        Stage::Repo => "Repositories",
        Stage::Pr => "Pull requests",
    };
    let vis = s.visible();
    let b = block(format!(" {title} ({}) ", vis.len()), true);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let [top, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    let mut filters = vec![];
    if !s.title.is_empty() {
        filters.push(format!("title~{}", s.title));
    }
    if !s.author.is_empty() {
        filters.push(format!("author~{}", s.author));
    }
    if !s.reviewer.is_empty() {
        filters.push(format!("reviewer~{}", s.reviewer));
    }
    let status = if s.stage == Stage::Pr { format!("status: {:?}  ", s.status) } else { String::new() };
    f.render_widget(Paragraph::new(format!("{status}filters: {}", if filters.is_empty() { "none".into() } else { filters.join(", ") })).dark_gray(), top);

    let loading = if s.stage == Stage::Pr {
        match &s.prs {
            Load::Loading => Some(("Loading…".to_string(), false)),
            Load::Failed(e) => Some((format!("{e}\n\nPress R to retry."), true)),
            _ => None,
        }
    } else {
        match &s.items {
            Load::Loading => Some(("Loading…".to_string(), false)),
            Load::Failed(e) => Some((format!("{e}\n\nPress Enter to type a name, R to retry."), true)),
            _ => None,
        }
    };
    if let Some((t, err)) = loading {
        return f.render_widget(msg_line(&t, err), body);
    }
    if vis.is_empty() {
        return f.render_widget(msg_line("Nothing matches.", false), body);
    }
    let items: Vec<ListItem> = if s.stage == Stage::Pr {
        let prs = s.prs.ready().map(|v| v.as_slice()).unwrap_or(&[]);
        vis.iter().map(|&i| pr_item(&prs[i])).collect()
    } else {
        let it = s.items.ready().map(|v| v.as_slice()).unwrap_or(&[]);
        vis.iter().map(|&i| ListItem::new(it[i].clone())).collect()
    };
    f.render_stateful_widget(List::new(items).highlight_style(hl(true)), body, &mut list_state(s.cursor.min(vis.len() - 1)));
}

fn pr_item(p: &PullRequest) -> ListItem<'static> {
    let status = match p.status {
        PrStatus::Active if p.is_draft => "draft".yellow(),
        PrStatus::Active => "active".green(),
        PrStatus::Completed => "completed".blue(),
        PrStatus::Abandoned => "abandoned".dark_gray(),
        PrStatus::All => "".into(),
    };
    ListItem::new(Line::from(vec![
        format!("#{:<6}", p.id).cyan(),
        format!("{}  ", p.title).bold(),
        format!("{}  ", p.author.name).yellow(),
        format!("{} → {}  ", p.source_branch, p.target_branch).dark_gray(),
        status,
    ]))
}

// ---- review screen ----

fn vote_icon(v: Vote) -> Span<'static> {
    match v {
        Vote::Approved => "✓".green(),
        Vote::ApprovedWithSuggestions => "✓".yellow(),
        Vote::NoVote => "○".dark_gray(),
        Vote::WaitingForAuthor => "⏸".yellow(),
        Vote::Rejected => "✗".red(),
    }
}

fn draw_review(f: &mut Frame, r: &mut Review, head: Rect, main: Rect) {
    let left_w = if r.zoom { 0 } else { (main.width / 4).clamp(28, 50).min(main.width / 2) };
    let [left, right] = Layout::horizontal([Constraint::Length(left_w), Constraint::Min(1)]).areas(main);
    if r.focus != Panel::Comments {
        r.comments_src = if r.focus == Panel::Threads { Panel::Threads } else { Panel::Diff };
    }

    // The comments panel sits below the diff and is hidden when there is nothing to show.
    let cwidth = (right.width as usize).saturating_sub(2).max(10);
    r.cwidth = cwidth;
    let sig: Vec<u64> = r.active_refs().iter().map(|t| t.id).collect();
    if sig != r.csig {
        r.csig = sig;
        r.comment_idx = 0;
        r.cscroll = 0;
    }
    let (clines, cstarts) = {
        let threads = r.active_refs();
        if threads.is_empty() { (vec![], vec![]) } else { comments::panel_lines(&threads, r.comment_idx, cwidth) }
    };
    let reading = r.focus == Panel::Comments;
    if reading && clines.is_empty() {
        r.focus = r.comments_src;
    }
    let ch = if clines.is_empty() {
        0
    } else {
        let share = if reading { 3 } else { 2 };
        let want = (clines.len() as u16 + 2).min((main.height * share / 5).max(5));
        if reading || main.height >= want + 8 { want } else { 0 }
    };
    let [dright, cright] = Layout::vertical([Constraint::Min(1), Constraint::Length(ch)]).areas(right);

    let inner = Block::bordered().inner(dright);
    r.diff_w = inner.width as usize;
    r.diff_h = inner.height as usize;
    r.sync_mode(r.diff_w);
    let mode = if r.eff == DiffMode::Side { "side-by-side" } else { "unified" };
    let file = r.current_file().map_or(String::new(), |c| format!("{} · ", c.path));
    let title = if r.code.is_some() {
        codeview::title(r)
    } else {
        format!(" 0 Diff · {file}{} · {mode} ", scope_label(r))
    };
    let title = match &r.working {
        Some(w) => format!("{title}· {w} "),
        None => title,
    };
    // full screen has no header, so the title carries what must not be missed
    let title = match (r.zoom, r.new_iteration) {
        (true, Some(_)) => format!(" NEW PUSH: R loads it ·{title}"),
        _ => title,
    };
    let diff_block = block(title, r.focus == Panel::Diff);

    if !r.zoom {
        f.render_widget(Paragraph::new(header_lines(r)), head);
        let [files, commits, threads] = Layout::vertical([Constraint::Fill(4), Constraint::Fill(3), Constraint::Fill(3)]).areas(left);
        draw_files(f, r, files);
        draw_commits(f, r, commits);
        draw_threads(f, r, threads);
    }
    f.render_widget(diff_block, dright);
    if r.code.is_some() {
        codeview::draw(f, r, inner);
    } else {
        draw_diff(f, r, inner);
    }
    if ch > 0 {
        let title = format!(" 4 Comments ({}) ", r.active_threads().len());
        let b = if r.focus == Panel::Comments {
            block(title, true)
        } else {
            Block::bordered().title(title).border_style(Style::new().fg(Color::DarkGray))
        };
        let inner = b.inner(cright);
        f.render_widget(b, cright);
        if r.cscroll == usize::MAX {
            r.cscroll = cstarts.get(r.comment_idx).copied().unwrap_or(0);
        }
        r.cscroll = r.cscroll.min(clines.len().saturating_sub(inner.height as usize));
        let scroll = r.cscroll;
        f.render_widget(Paragraph::new(clines).scroll((scroll as u16, 0)), inner);
    }
}

fn scope_label(r: &Review) -> String {
    match r.scope_commit() {
        None => "whole PR".into(),
        Some(c) => format!("commit {}", short(&c.id)),
    }
}

fn short(id: &str) -> &str {
    &id[..id.char_indices().nth(8).map_or(id.len(), |(i, _)| i)]
}

/// Two compact lines: PR, scope and revision; then author, branches, votes and checks.
fn header_lines(r: &Review) -> Vec<Line<'static>> {
    let mut spans = vec![format!(" PR #{} ", r.id).black().on_green()];
    if let Load::Ready(pr) = &r.pr {
        spans.push(format!(" {} ", pr.title).bold());
        if pr.status != PrStatus::Active || pr.is_draft {
            spans.push(format!("[{}] ", status_label(pr)).yellow());
        }
    }
    if r.new_iteration.is_some() {
        spans.push(" NEW PUSH: R loads it ".black().on_yellow());
    }
    if r.refresh_failed {
        spans.push("· refresh failed ".red());
    }
    spans.push(format!("· scope: {} ", scope_label(r)).cyan());
    match &r.rev {
        Load::Ready(v) => spans.push(format!("· iteration {} ({}) · base {} ", v.iteration, short(&v.source_commit), short(&v.base_commit)).dark_gray()),
        Load::Loading => spans.push("· loading revision…".dark_gray()),
        Load::Failed(_) => spans.push("· revision unavailable".red()),
    }
    let mut l2: Vec<Span<'static>> = vec![Span::raw(" ")];
    match &r.pr {
        Load::Ready(p) => {
            l2.push(p.author.name.clone().yellow());
            l2.push(format!(" · {} → {} · ", p.source_branch, p.target_branch).dark_gray());
            if p.reviewers.is_empty() {
                l2.push("no reviewers".dark_gray());
            }
            for rv in &p.reviewers {
                l2.push(vote_icon(rv.vote));
                l2.push(format!("{} ", rv.identity.name).into());
            }
        }
        Load::Loading => l2.push("loading pull request…".dark_gray()),
        Load::Failed(e) => l2.push(format!("Error: {e}").red()),
    }
    l2.push("· checks ".dark_gray());
    match &r.checks {
        Load::Loading => l2.push("…".dark_gray()),
        Load::Failed(_) => l2.push("unavailable".red()),
        Load::Ready(c) if c.is_empty() => l2.push("none".dark_gray()),
        Load::Ready(c) => {
            let n = |s: CheckState| c.iter().filter(|k| k.state == s).count();
            l2.push(format!("✓{} ", n(CheckState::Succeeded)).green());
            l2.push(format!("✗{} ", n(CheckState::Failed)).red());
            l2.push(format!("…{}", n(CheckState::Pending)).yellow());
        }
    }
    vec![Line::from(spans), Line::from(l2)]
}

fn info_lines(r: &Review) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = vec![];
    match &r.pr {
        Load::Loading => lines.push("Loading pull request…".dark_gray().into()),
        Load::Failed(e) => lines.push(format!("Error: {e}").red().into()),
        Load::Ready(p) => {
            lines.push(Line::from(vec![format!("{} ", p.title).bold()]));
            let st = status_label(p);
            lines.push(Line::from(vec![p.author.name.clone().yellow(), format!(" · {st} · {}", p.created).dark_gray()]));
            lines.push(format!("{} → {}", p.source_branch, p.target_branch).dark_gray().into());
            for rv in &p.reviewers {
                lines.push(Line::from(vec![vote_icon(rv.vote), format!(" {}{}", rv.identity.name, if rv.required { " (required)" } else { "" }).into()]));
            }
        }
    }
    match &r.checks {
        Load::Loading => lines.push("Checks: loading…".dark_gray().into()),
        Load::Failed(e) => lines.push(format!("Checks: {e}").red().into()),
        Load::Ready(c) if c.is_empty() => lines.push("Checks: none".dark_gray().into()),
        Load::Ready(c) => {
            for ck in c {
                let icon = match ck.state {
                    CheckState::Succeeded => "✓".green(),
                    CheckState::Failed => "✗".red(),
                    CheckState::Pending => "…".yellow(),
                    CheckState::NotApplicable => "–".dark_gray(),
                };
                lines.push(Line::from(vec![icon, format!(" {}{}", ck.name, if ck.blocking { " (blocking)" } else { "" }).into()]));
            }
        }
    }
    if let Load::Ready(p) = &r.pr {
        lines.push("".into());
        lines.extend(p.description.lines().map(|l| Line::from(l.to_string())));
    }
    lines
}

fn draw_files(f: &mut Frame, r: &Review, area: Rect) {
    let focused = r.focus == Panel::Files;
    let n = r.file_list().map_or(0, |v| v.len());
    let title = if r.filtering || !r.filter.is_empty() {
        let shown = r.file_list().map_or(0, |v| v.iter().filter(|f| tree::matches(&f.path, &r.filter)).count());
        let caret = if r.filtering { "▏" } else { "" };
        format!(" 1 Files ({shown}/{n}) /{}{caret} ", r.filter)
    } else {
        format!(" 1 Files ({n}) ")
    };
    let b = block(title, focused);
    let inner = b.inner(area);
    f.render_widget(b, area);
    match r.files() {
        Load::Loading => f.render_widget(msg_line("Loading files…", false), inner),
        Load::Failed(e) => f.render_widget(msg_line(&e, true), inner),
        Load::Ready(v) if v.is_empty() => f.render_widget(msg_line("No changed files.", false), inner),
        Load::Ready(v) => {
            // the last line shows the full path of the selection
            let (list_area, path_area) = if inner.height >= 4 {
                let [a, b] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
                (a, Some(b))
            } else {
                (inner, None)
            };
            let w = list_area.width as usize;
            let rows = r.file_rows();
            if rows.is_empty() {
                return f.render_widget(msg_line("No files match the filter.", false), list_area);
            }
            let items: Vec<ListItem> = rows
                .iter()
                .map(|row| {
                    let indent = " ".repeat(row.depth * 2);
                    match &row.kind {
                        tree::RowKind::Dir { collapsed, .. } => {
                            let used = indent.len() + 2;
                            let name = tree::shorten_dir(&row.name, w.saturating_sub(used));
                            let arrow = if *collapsed { "▸ " } else { "▾ " };
                            ListItem::new(Line::from(vec![format!("{indent}{arrow}").dark_gray(), name.blue().bold()]))
                        }
                        tree::RowKind::File(i) => {
                            let c = &v[*i];
                            let (k, col) = match c.kind {
                                ChangeKind::Add => ("A", Color::Green),
                                ChangeKind::Edit => ("M", Color::Yellow),
                                ChangeKind::Delete => ("D", Color::Red),
                                ChangeKind::Rename => ("R", Color::Cyan),
                            };
                            let t = r.thread_count(&c.path);
                            let badge = if t > 0 { format!(" ●{t}") } else { String::new() };
                            // kind, indent and badge always stay; the name is shortened last
                            let fixed = indent.len() + 2 + tree::width(&badge);
                            let dir = tree::shorten_dir(&row.dir, w.saturating_sub(fixed + tree::width(&row.name) + 1).min(24));
                            let name = tree::middle(&row.name, w.saturating_sub(fixed + if dir.is_empty() { 0 } else { tree::width(&dir) + 1 }).max(4));
                            let mut s = vec![Span::raw(indent), Span::styled(format!("{k} "), Style::new().fg(col)), name.into()];
                            if !dir.is_empty() {
                                s.push(format!(" {dir}").dark_gray());
                            }
                            if t > 0 {
                                s.push(badge.yellow());
                            }
                            ListItem::new(Line::from(s))
                        }
                    }
                })
                .collect();
            f.render_stateful_widget(List::new(items).highlight_style(hl(focused)), list_area, &mut list_state(r.sel_row(&rows)));
            if let (Some(pa), Some(sel)) = (path_area, r.current_file()) {
                let full = match &sel.old_path {
                    Some(o) => format!("{} ← {o}", sel.path),
                    None => sel.path.clone(),
                };
                f.render_widget(Paragraph::new(tree::tail(&full, pa.width as usize)).style(Style::new().fg(Color::Cyan)), pa);
            }
        }
    }
}

fn draw_commits(f: &mut Frame, r: &Review, area: Rect) {
    let focused = r.focus == Panel::Commits;
    let n = r.commits.ready().map_or(0, |c| c.len());
    let b = block(format!(" 2 Commits ({n}) "), focused);
    let inner = b.inner(area);
    f.render_widget(b, area);
    match &r.commits {
        Load::Loading => f.render_widget(msg_line("Loading commits…", false), inner),
        Load::Failed(e) => f.render_widget(msg_line(e, true), inner),
        Load::Ready(cs) => {
            let mark = |on: bool| if on { "▶ " } else { "  " };
            let mut items = vec![ListItem::new(Line::from(vec![mark(r.scope.is_none()).green(), "Whole PR".bold()]))];
            items.extend(cs.iter().enumerate().map(|(i, c)| {
                let first = c.message.lines().next().unwrap_or("");
                ListItem::new(Line::from(vec![mark(r.scope == Some(i)).green(), format!("{} ", short(&c.id)).yellow(), first.to_string().into()]))
            }));
            f.render_stateful_widget(List::new(items).highlight_style(hl(focused)), inner, &mut list_state(r.commit_cur));
        }
    }
}

fn draw_threads(f: &mut Frame, r: &Review, area: Rect) {
    let focused = r.focus == Panel::Threads;
    let n = r.threads.ready().map_or(0, |c| c.len());
    let b = block(format!(" 3 Threads ({n}) "), focused);
    let inner = b.inner(area);
    f.render_widget(b, area);
    match &r.threads {
        Load::Loading => f.render_widget(msg_line("Loading threads…", false), inner),
        Load::Failed(e) => f.render_widget(msg_line(e, true), inner),
        Load::Ready(v) if v.is_empty() => f.render_widget(msg_line("No threads.", false), inner),
        Load::Ready(v) => {
            let items: Vec<ListItem> = v
                .iter()
                .map(|t| {
                    let (icon, col) = if t.status.is_resolved() { ("✓", Color::Green) } else if t.status == ThreadStatus::Unknown { ("•", Color::Gray) } else { ("●", Color::Yellow) };
                    let loc = t.anchor.as_ref().map_or("general".to_string(), |a| format!("{}:{}", a.path, a.line));
                    let first = t.comments.first().map_or("", |c| c.content.lines().next().unwrap_or(""));
                    ListItem::new(Line::from(vec![Span::styled(format!("{icon} "), Style::new().fg(col)), format!("{loc} ").cyan(), first.to_string().dark_gray()]))
                })
                .collect();
            f.render_stateful_widget(List::new(items).highlight_style(hl(focused)), inner, &mut list_state(r.thread_cur));
        }
    }
}

fn draw_diff(f: &mut Frame, r: &mut Review, area: Rect) {
    let (w, h) = (area.width as usize, area.height as usize);
    if r.current_file().is_none() {
        let t = match r.files() {
            Load::Failed(e) => format!("Error: {e}"),
            Load::Loading => "Loading…".into(),
            Load::Ready(_) => "No file selected.".into(),
        };
        return f.render_widget(msg_line(&t, matches!(r.files(), Load::Failed(_))), area);
    }
    let focused = r.focus == Panel::Diff;
    let inline = if r.inline { r.inline_threads() } else { Default::default() };
    let trows = r.thread_rows();
    let tstatus = |row: usize| -> Option<Color> {
        let ts = r.threads.ready()?;
        let idx = trows.get(&row)?;
        Some(if idx.iter().all(|&i| ts[i].status.is_resolved()) { Color::Green } else { Color::Yellow })
    };
    let Some(v) = r.view() else {
        return f.render_widget(msg_line("Loading diff…", false), area);
    };
    let (diff, unified) = match &v.data {
        Load::Loading => return f.render_widget(msg_line("Loading diff…", false), area),
        Load::Failed(e) => return f.render_widget(msg_line(&format!("Could not load diff: {e}"), true), area),
        Load::Ready(DiffData::Binary) => return f.render_widget(msg_line("Binary file: no diff shown.", false), area),
        Load::Ready(DiffData::Text { diff, unified }) => (diff, unified),
    };
    let total = v.len();
    if total == 0 {
        return f.render_widget(msg_line("No differences.", false), area);
    }
    // inline comments are extra screen rows under their line; they are not cursor positions
    let mut extras: std::collections::HashMap<usize, Vec<Line<'static>>> = std::collections::HashMap::new();
    if r.inline
        && let Some(ts) = r.threads.ready()
    {
        for (row, idx) in &inline {
            let mut ls = vec![];
            for &i in idx {
                ls.extend(comments::inline_lines(&ts[i], w, 7));
            }
            extras.insert(*row, ls);
        }
    }
    let extra_h = |a: usize, b: usize| -> usize { extras.iter().filter(|(k, _)| (a..=b).contains(k)).map(|(_, v)| v.len()).sum() };
    // keep the cursor in view
    let mut top = v.top.min(total.saturating_sub(1));
    if v.cursor < top {
        top = v.cursor;
    }
    while top < v.cursor && h > 0 && v.cursor - top + 1 + extra_h(top, v.cursor.saturating_sub(1)) > h {
        top += 1;
    }
    let cur_bg = if focused { CUR_BG } else { Color::Rgb(40, 40, 50) };
    let mut lines: Vec<Line> = vec![];
    let (old_hl, new_hl) = (&v.old_hl, &v.new_hl);
    let toks = |hl: &'_ Vec<Vec<Token>>, n: Option<u32>| -> Vec<Token> {
        n.and_then(|n| hl.get(n as usize - 1)).cloned().unwrap_or_default()
    };
    match v.mode {
        DiffMode::Unified => {
            for (i, u) in unified.iter().enumerate().skip(top) {
                if lines.len() >= h {
                    break;
                }
                let mark = tstatus(u.row).map_or(Span::raw(" "), |c| Span::styled("●", Style::new().fg(c)));
                let mut line = if u.kind == RowKind::HunkHeader {
                    Line::from(vec![mark, Span::styled(u.text.clone(), Style::new().fg(Color::Cyan))])
                } else {
                    let (sign, st, em) = match u.kind {
                        RowKind::Added => ("+", Style::new().fg(Color::Green).bg(ADD_BG), Style::new().bg(GREEN_BG)),
                        RowKind::Removed => ("-", Style::new().fg(Color::Red).bg(DEL_BG), Style::new().bg(RED_BG)),
                        _ => (" ", Style::new(), Style::new()),
                    };
                    let tk = if u.kind == RowKind::Removed { toks(old_hl, u.old_number) } else { toks(new_hl, u.new_number) };
                    let base = if tk.is_empty() { st } else { st.fg(Color::Reset) };
                    let num = |n: Option<u32>| n.map_or("    ".into(), |n| format!("{n:>4}"));
                    let mut s = vec![mark, Span::styled(format!("{} {} ", num(u.old_number), num(u.new_number)), Style::new().fg(Color::DarkGray)), Span::styled(sign, st)];
                    s.extend(style::paint(&u.text, &style::Paint { tokens: &tk, emph: &u.emphasis, base, em, cursor: None }));
                    let line = Line::from(s);
                    line.style(Style::new().bg(st.bg.unwrap_or(Color::Reset)))
                };
                if i == v.cursor {
                    line = line.style(Style::new().bg(cur_bg));
                }
                lines.push(line);
                lines.extend(extras.get(&i).cloned().unwrap_or_default());
            }
        }
        DiffMode::Side => {
            let half = w.saturating_sub(2) / 2;
            for (i, row) in diff.rows.iter().enumerate().skip(top) {
                if lines.len() >= h {
                    break;
                }
                let mark = tstatus(i).map_or(Span::raw(" "), |c| Span::styled("●", Style::new().fg(c)));
                let mut line = if row.kind == RowKind::HunkHeader {
                    Line::from(vec![mark, Span::styled(row.header.clone().unwrap_or_default(), Style::new().fg(Color::Cyan))])
                } else {
                    let (ls, rs) = match row.kind {
                        RowKind::Removed => (Some(false), None),
                        RowKind::Added => (None, Some(true)),
                        RowKind::Modified => (Some(false), Some(true)),
                        _ => (None, None),
                    };
                    let mut s = vec![mark];
                    s.extend(cell(row.left.as_ref(), ls, half, old_hl));
                    s.push(Span::styled("│", Style::new().fg(Color::DarkGray)));
                    s.extend(cell(row.right.as_ref(), rs, half, new_hl));
                    Line::from(s)
                };
                if i == v.cursor {
                    line = line.style(Style::new().bg(cur_bg));
                }
                lines.push(line);
                lines.extend(extras.get(&i).cloned().unwrap_or_default());
            }
        }
    }
    lines.truncate(h);
    if let Some(v) = r.view_mut() {
        v.top = top;
    }
    f.render_widget(Paragraph::new(lines), area);
}

/// One half of a side-by-side row; `changed` is `Some(is_added)` for changed lines.
fn cell(l: Option<&DiffLine>, changed: Option<bool>, w: usize, hl: &[Vec<Token>]) -> Vec<Span<'static>> {
    let Some(l) = l else { return style::fit(vec![], w, Style::new()) };
    let (st, em) = match changed {
        Some(true) => (Style::new().fg(Color::Green).bg(ADD_BG), Style::new().bg(GREEN_BG)),
        Some(false) => (Style::new().fg(Color::Red).bg(DEL_BG), Style::new().bg(RED_BG)),
        None => (Style::new(), Style::new()),
    };
    let tk = l.number.checked_sub(1).and_then(|n| hl.get(n as usize)).cloned().unwrap_or_default();
    let base = if tk.is_empty() { st } else { st.fg(Color::Reset) };
    let mut s = vec![Span::styled(format!("{:>4} ", l.number), Style::new().fg(Color::DarkGray).bg(st.bg.unwrap_or(Color::Reset)))];
    s.extend(style::paint(&l.text, &style::Paint { tokens: &tk, emph: &l.emphasis, base, em, cursor: None }));
    style::fit(s, w, Style::new().bg(st.bg.unwrap_or(Color::Reset)))
}

// ---- modals ----

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let (w, h) = (w.min(area.width), h.min(area.height));
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

fn help_section(lines: &mut Vec<Line<'static>>, title: &str, entries: &[(&'static str, &'static str)]) {
    lines.push(Line::from(title.to_string()).style(Style::new().fg(Color::Green).bold()));
    for (key, description) in entries {
        lines.push(Line::from(vec![
            Span::styled(format!("  {key:<24}"), Style::new().fg(Color::Yellow).bold()),
            Span::raw(*description),
        ]));
    }
    lines.push(Line::default());
}

fn help_lines(screen: &Screen, select: &Select, width: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    match screen {
        Screen::Select => {
            let stage_name = match select.stage {
                Stage::Org => "Organizations",
                Stage::Project => "Projects",
                Stage::Repo => "Repositories",
                Stage::Pr => "Pull requests",
            };
            help_section(&mut lines, stage_name, &[
                ("j/k, ↑/↓", "move through the list"),
                ("gg, G / Home, End", "jump to the first / last item"),
                ("Ctrl-D/U, PgDn/PgUp", "move half / full page down or up"),
                ("Enter", "choose the highlighted item"),
                ("/", "filter by name or title"),
                ("c", "clear filters"),
                ("R", "refresh the list"),
                ("Esc", match select.stage {
                    Stage::Org => "no action at the organization level",
                    Stage::Project => "go back to organizations",
                    Stage::Repo => "go back to projects",
                    Stage::Pr => "go back to repositories",
                }),
                ("q", "quit"),
            ]);
            if select.stage == Stage::Pr {
                help_section(&mut lines, "Pull request filters and actions", &[
                    ("a / r", "filter by author / reviewer"),
                    ("s", "cycle status: active, completed, abandoned, all"),
                    ("o", "open the selected pull request in a browser"),
                ]);
            }
        }
        Screen::Review(r) => {
            let panel_navigation = match r.focus {
                Panel::Diff => ("h / ← / BackTab", "return to side panel; Tab opens comments when present"),
                Panel::Comments => ("Esc / h / ← / BackTab", "return to source; Tab returns to last side panel"),
                _ => ("h/l, Tab/BackTab", "previous / next side panel"),
            };
            let thread_navigation = match r.focus {
                Panel::Diff => "previous / next change",
                Panel::Comments => "previous / next thread",
                _ => "previous / next side panel",
            };
            help_section(&mut lines, "Review navigation", &[
                ("j/k, ↑/↓, PgDn/PgUp", "move or scroll in the focused panel"),
                ("gg, G / Home, End", "jump to the first / last item"),
                ("Ctrl-D/U", "move half a page down / up"),
                ("0-4", "focus Diff / Files / Commits / Threads / Comments"),
                panel_navigation,
                ("[ / ]", thread_navigation),
                ("Esc", "back, close full screen, or return to selection"),
            ]);
            help_section(&mut lines, "Review actions", &[
                ("t", "show or hide inline comments"),
                ("C", "comment on the pull request"),
                ("S / F", "search PR content / the whole repository"),
                ("i", "show PR details and checks"),
                ("v", "vote on the pull request"),
                ("e", "open the selected file in an editor (with confirmation)"),
                ("R / o / q", "refresh / open in browser / quit"),
            ]);
            let context_start = lines.len();
            match r.focus {
                Panel::Files => help_section(&mut lines, "Files", &[
                    ("Enter", "fold a folder or show the selected file's diff"),
                    ("/", "filter files by name, path, or extension; Esc clears"),
                    ("`", "toggle tree / flat file list"),
                    ("f", "open the selected file"),
                    ("z", "toggle full-screen file view"),
                ]),
                Panel::Commits => help_section(&mut lines, "Commits", &[
                    ("Enter", "select a commit scope (select the first row for the whole PR)"),
                ]),
                Panel::Threads => help_section(&mut lines, "Threads", &[
                    ("Enter", "read the selected thread and jump to its location"),
                    ("r / x", "reply / resolve or reactivate"),
                ]),
                Panel::Comments => help_section(&mut lines, "Comments", &[
                    ("j/k, ↑/↓", "scroll comments"),
                    ("[ / ]", "previous / next thread"),
                    ("Enter", "open the selected thread"),
                    ("r / x", "reply / resolve or reactivate"),
                    ("Esc / Tab", "return to source / last side panel"),
                ]),
                Panel::Diff if r.code.is_some() => help_section(&mut lines, "Code view", &[
                    ("j/k, ↑/↓", "move through the file"),
                    ("w / b", "move to the next / previous symbol"),
                    ("gd / gr", "find definition / references"),
                    ("Ctrl-O/N", "go back / forward in code history"),
                    ("[ / ]", "previous / next change; D toggles removed lines"),
                    ("/, n/N", "search this file; next / previous match"),
                    ("Enter / r / x", "read thread / reply / resolve on this line"),
                    ("c / e", "comment on line / open in editor"),
                    ("f / Esc", "close code / go back, then close"),
                ]),
                Panel::Diff => help_section(&mut lines, "Diff", &[
                    ("j/k, ↑/↓", "move through the diff"),
                    ("[ / ]", "previous / next change"),
                    ("s", "toggle unified / side-by-side diff"),
                    ("H / L", "prefer old / new side"),
                    ("Enter / f", "read a thread here or open the file at this line"),
                    ("c", "comment on the line"),
                    ("/, n/N", "search diff; next / previous match"),
                    ("gd / gr", "find definition / references"),
                    ("J / K", "next / previous file; z toggles full screen"),
                ]),
            }
            let context_len = lines.len() - context_start;
            lines.rotate_right(context_len);
        }
    }
    while lines.last().is_some_and(|line| line.spans.is_empty()) {
        lines.pop();
    }
    if width < 50 {
        lines = lines.into_iter().flat_map(|line| {
            if line.spans.len() == 2 {
                vec![
                    Line::from(Span::styled(line.spans[0].content.trim_end().to_owned(), line.spans[0].style)),
                    Line::from(vec![Span::raw("    "), line.spans[1].clone()]),
                ]
            } else {
                vec![line]
            }
        }).collect();
    }
    lines
}

fn draw_modal(f: &mut Frame, m: &mut Modal, screen: &Screen, select: &Select) {
    let area = f.area();
    let popup = |f: &mut Frame, w: u16, h: u16, title: &str| {
        let a = centered(area, w, h);
        f.render_widget(Clear, a);
        let b = Block::bordered().title(format!(" {title} ")).border_style(Style::new().fg(Color::Yellow));
        let inner = b.inner(a);
        f.render_widget(b, a);
        inner
    };
    match m {
        Modal::Help { scroll } => {
            let width = area.width.saturating_sub(2).min(84);
            let height = area.height.saturating_sub(2).min(32);
            let inner = popup(f, width, height, "Help · j/k or PgUp/PgDn scroll · Esc/q/? close");
            let lines = help_lines(screen, select, inner.width);
            *scroll = (*scroll).min(lines.len().saturating_sub(1).min(u16::MAX as usize) as u16);
            f.render_widget(
                Paragraph::new(lines.into_iter().skip(*scroll as usize).collect::<Vec<_>>())
                    .wrap(Wrap { trim: false }),
                inner,
            );
        }
        Modal::Matches { query, hits, sel } => {
            let inner = popup(f, area.width.saturating_sub(4), area.height.saturating_sub(2),
                &format!("Search: {query} ({} matches, max 1000) - j/k, Enter, Esc", hits.len()));
            let items = hits.iter().map(|h| ListItem::new(h.preview.clone())).collect::<Vec<_>>();
            f.render_stateful_widget(List::new(items).highlight_style(hl(true)), inner, &mut list_state(*sel));
        }
        Modal::Info { scroll } => {
            let Screen::Review(r) = screen else { return };
            let inner = popup(f, area.width.saturating_sub(4), area.height.saturating_sub(2), "PR info / checks - j/k scroll, Esc close");
            f.render_widget(Paragraph::new(info_lines(r)).wrap(Wrap { trim: false }).scroll((*scroll, 0)), inner);
        }
        Modal::Input { title, kind, area: ta } => {
            let multi = kind.multiline();
            let h = if multi { (area.height / 3 * 2).max(8) } else { 3 };
            let inner = popup(f, (area.width / 3 * 2).max(40), h.saturating_add(2), title);
            let [body, hint] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
            let scroll_y = (ta.row + 1).saturating_sub(body.height as usize);
            let before: String = ta.lines[ta.row].chars().take(ta.col).collect();
            let cx = before.chars().map(|c| c.width().unwrap_or(0)).sum::<usize>();
            let scroll_x = (cx + 1).saturating_sub(body.width as usize);
            let lines: Vec<Line> = ta.lines.iter().map(|l| Line::from(l.as_str())).collect();
            f.render_widget(Paragraph::new(lines).scroll((scroll_y as u16, scroll_x as u16)), body);
            let hint_text = match kind {
                InputKind::Comment(_) | InputKind::Reply(_) => "Ctrl-S send · Esc cancel (you will be asked to confirm)",
                _ => "Enter accept · Esc cancel",
            };
            f.render_widget(Paragraph::new(hint_text).dark_gray(), hint);
            if body.width > 0 && body.height > 0 {
                f.set_cursor_position((body.x + cx.saturating_sub(scroll_x) as u16, body.y + ta.row.saturating_sub(scroll_y) as u16));
            }
        }
        Modal::Confirm { text, .. } => {
            let h = text.lines().count().saturating_add(4).min(u16::MAX as usize) as u16;
            let inner = popup(f, (area.width / 3 * 2).max(40), h.min(area.height), "Confirm");
            let mut lines: Vec<Line> = text.lines().map(Line::from).collect();
            lines.push("".into());
            lines.push(Line::from(vec!["[y/Enter]".green().bold(), " confirm   ".into(), "[n/Esc]".red().bold(), " cancel".into()]));
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        }
        Modal::Vote(sel) => {
            let inner = popup(f, 40, Vote::ALL.len() as u16 + 3, "Vote");
            let items: Vec<ListItem> = Vote::ALL.iter().map(|v| ListItem::new(Line::from(vec![vote_icon(*v), format!(" {}", v.label()).into()]))).collect();
            f.render_stateful_widget(List::new(items).highlight_style(hl(true)), inner, &mut list_state(*sel));
        }
        Modal::Hits { title, hits, sel, .. } => {
            let inner = popup(f, area.width.saturating_sub(4), area.height.saturating_sub(2),
                &format!("{title} ({} results) - j/k, Enter, Esc", hits.len()));
            let items: Vec<ListItem> = hits
                .iter()
                .map(|h| ListItem::new(Line::from(vec![format!("{}:{} ", h.path, h.line).cyan(), h.text.clone().into()])))
                .collect();
            f.render_stateful_widget(List::new(items).highlight_style(hl(true)), inner, &mut list_state(*sel));
        }
        Modal::Pick { items, sel, .. } => {
            let inner = popup(f, 40, items.len().saturating_add(2).min(area.height as usize) as u16, "Which symbol?");
            let li: Vec<ListItem> = items.iter().map(|(c, t)| ListItem::new(format!("{t}  (col {c})"))).collect();
            f.render_stateful_widget(List::new(li).highlight_style(hl(true)), inner, &mut list_state(*sel));
        }
        Modal::Thread { ids, idx, scroll } => {
            let Screen::Review(r) = screen else { return };
            let Some(id) = ids.get(*idx) else { return };
            let Some(t) = r.threads.ready().and_then(|v| v.iter().find(|t| t.id == *id)) else { return };
            let title = format!("Thread #{} ({}/{})", t.id, *idx + 1, ids.len());
            let inner = popup(f, (area.width / 4 * 3).max(40), (area.height / 4 * 3).max(8), &title);
            let [body, hint] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
            let loc = t.anchor.as_ref().map_or("general comment".to_string(), |a| format!("{}:{} ({:?})", a.path, a.line, a.side));
            let mut lines = vec![Line::from(vec![loc.cyan(), format!("  [{:?}]", t.status).yellow()]), "".into()];
            for c in &t.comments {
                lines.push(Line::from(vec![c.author.clone().bold(), format!("  {}", c.date).dark_gray()]));
                lines.extend(c.content.lines().map(|l| Line::from(format!("  {l}"))));
                lines.push("".into());
            }
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).scroll((*scroll, 0)), body);
            f.render_widget(Paragraph::new("j/k scroll · n/p next/prev thread · r reply · x resolve/reactivate · Esc close").dark_gray(), hint);
        }
    }
}
