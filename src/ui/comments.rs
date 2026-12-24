//! Rendering of review threads: the full conversation panel and compact inline blocks.

use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};

use super::style::{pretty_date, wrap};
use crate::model::*;

pub fn status_color(s: ThreadStatus) -> Color {
    if s.is_resolved() {
        Color::Green
    } else if s == ThreadStatus::Unknown {
        Color::Gray
    } else {
        Color::Yellow
    }
}

pub fn status_label(s: ThreadStatus) -> &'static str {
    match s {
        ThreadStatus::Active => "active",
        ThreadStatus::Fixed => "resolved",
        ThreadStatus::WontFix => "won't fix",
        ThreadStatus::Closed => "closed",
        ThreadStatus::ByDesign => "by design",
        ThreadStatus::Pending => "pending",
        ThreadStatus::Unknown => "comment",
    }
}

pub fn location(t: &Thread) -> String {
    t.anchor.as_ref().map_or("general".into(), |a| format!("{}:{} ({:?})", a.path, a.line, a.side))
}

/// Full conversation of every thread, wrapped to `width`. Also returns the line where each
/// thread starts. The `selected` thread is marked.
pub fn panel_lines(threads: &[&Thread], selected: usize, width: usize) -> (Vec<Line<'static>>, Vec<usize>) {
    let mut lines = Vec::new();
    let mut starts = Vec::new();
    for (n, t) in threads.iter().enumerate() {
        starts.push(lines.len());
        let mark = if threads.len() > 1 && n == selected { "▶ " } else { "" };
        lines.push(Line::from(vec![
            Span::styled(format!("{mark}#{} ", t.id), Style::new().bold()),
            location(t).cyan(),
            Span::styled(format!("  [{}]", status_label(t.status)), Style::new().fg(status_color(t.status))),
        ]));
        for c in &t.comments {
            lines.push(Line::from(vec![format!("  {}", c.author).bold(), format!("  {}", pretty_date(&c.date)).dark_gray()]));
            for l in wrap(&c.content, width.saturating_sub(4)) {
                lines.push(Line::from(format!("    {l}")));
            }
        }
        lines.push(Line::default());
    }
    (lines, starts)
}

/// Compact block shown under a code line: a colored bar, then each comment.
pub fn inline_lines(t: &Thread, width: usize, indent: usize) -> Vec<Line<'static>> {
    const MAX: usize = 12;
    let col = status_color(t.status);
    let bar = |text: Vec<Span<'static>>| {
        let mut s = vec![Span::raw(" ".repeat(indent)), Span::styled("┃ ", Style::new().fg(col))];
        s.extend(text);
        Line::from(s)
    };
    let body_w = width.saturating_sub(indent + 4).max(8);
    let mut out = vec![bar(vec![Span::styled(format!("#{} {}", t.id, status_label(t.status)), Style::new().fg(col).bold())])];
    let mut more = 0;
    for c in &t.comments {
        if out.len() < MAX {
            out.push(bar(vec![c.author.clone().bold(), format!("  {}", pretty_date(&c.date)).dark_gray()]));
        } else {
            more += 1;
            continue;
        }
        for l in wrap(&c.content, body_w) {
            if out.len() < MAX {
                out.push(bar(vec![Span::raw(format!("  {l}"))]));
            } else {
                more += 1;
            }
        }
    }
    if more > 0 {
        out.push(bar(vec!["… more in the comments panel".dark_gray()]));
    }
    out
}
