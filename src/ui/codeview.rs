//! Drawing of the in-app code view: a whole file with the PR's changes marked.

use std::collections::HashMap;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthChar;

use super::code::Mark;
use super::comments;
use super::state::{Panel, Review};
use super::style::{self, Paint};

const ADD: Color = Color::Rgb(18, 48, 24);
const MODIFIED: Color = Color::Rgb(52, 44, 14);
const REMOVED: Color = Color::Rgb(60, 22, 26);
const CURSOR: Color = Color::Rgb(58, 62, 90);
/// Mark, line number and separator.
const GUTTER: usize = 8;

/// Drop the first `n` columns of `spans`.
fn skip(spans: Vec<Span<'static>>, n: usize) -> Vec<Span<'static>> {
    let mut left = n;
    spans
        .into_iter()
        .map(|s| {
            let text: String = s
                .content
                .chars()
                .skip_while(|c| {
                    let w = c.width().unwrap_or(0);
                    let drop = left > 0;
                    left = left.saturating_sub(w);
                    drop
                })
                .collect();
            Span::styled(text, s.style)
        })
        .collect()
}

pub fn draw(f: &mut Frame, r: &mut Review, area: Rect) {
    let (w, h) = (area.width as usize, area.height as usize);
    let inline = if r.inline { r.code_inline() } else { HashMap::new() };
    let commented = r.code_inline();
    let mut extras: HashMap<usize, Vec<Line<'static>>> = HashMap::new();
    if let Some(ts) = r.threads.ready() {
        for (line, idx) in &inline {
            let blocks = idx.iter().flat_map(|&i| comments::inline_lines(&ts[i], w, GUTTER));
            extras.insert(*line, blocks.collect());
        }
    }
    let focused = r.focus == Panel::Diff;
    let Some(history) = &mut r.code else { return };
    let show_removed = history.show_removed;
    let v = history.cur_mut();

    let removed_at = |i: usize| -> usize {
        if !show_removed {
            return 0;
        }
        v.removed.iter().filter(|(b, _)| *b == i).map(|(_, l)| l.len()).sum()
    };
    let height = |i: usize| 1 + removed_at(i) + extras.get(&i).map_or(0, Vec::len);
    let mut top = v.top.min(v.lines.len().saturating_sub(1));
    if v.center {
        top = v.cursor.saturating_sub(h / 3);
    }
    top = top.min(v.cursor);
    // the cursor line, with the removed lines above it, must fit
    while top < v.cursor && (top..v.cursor).map(height).sum::<usize>() + removed_at(v.cursor) + 1 > h {
        top += 1;
    }
    v.top = top;
    v.center = false;

    let text_w = w.saturating_sub(GUTTER);
    let cursor_range = v.ident_range();
    // shift long lines so the symbol cursor stays visible
    let col_w: usize = v
        .line()
        .chars()
        .take(v.col)
        .map(|c| if c == '\t' { 4 } else { c.width().unwrap_or(0) })
        .sum();
    let shift = (col_w + 12).saturating_sub(text_w);

    let mut out: Vec<Line> = vec![];
    let removed_lines = |i: usize, out: &mut Vec<Line>| {
        if !show_removed {
            return;
        }
        for (_, lines) in v.removed.iter().filter(|(b, _)| *b == i) {
            for l in lines {
                let bg = Style::new().bg(REMOVED);
                let paint = Paint { tokens: &l.tokens, emph: &[], base: bg, em: Style::new(), cursor: None };
                let mut s = vec![Span::styled(format!("-{:>5}  ", l.number), bg.fg(Color::Red))];
                s.extend(skip(style::paint(&l.text, &paint), shift));
                out.push(Line::from(style::fit(s, w, bg)));
            }
        }
    };
    for i in top..v.lines.len() {
        if out.len() >= h {
            break;
        }
        removed_lines(i, &mut out);
        let (sign, color, mut bg) = match v.marks[i] {
            Mark::Added => ("+", Color::Green, ADD),
            Mark::Modified => ("~", Color::Yellow, MODIFIED),
            Mark::Removed => ("-", Color::Red, REMOVED),
            Mark::None => (" ", Color::DarkGray, Color::Reset),
        };
        let at_cursor = i == v.cursor;
        if at_cursor {
            bg = if focused { CURSOR } else { Color::Rgb(40, 40, 50) };
        }
        let base = Style::new().bg(bg);
        let thread = if commented.contains_key(&i) { "●" } else { " " };
        let mut s = vec![
            Span::styled(format!("{sign}{:>5}", i + 1), base.fg(color)),
            Span::styled(format!("{thread} "), base.fg(Color::Yellow)),
        ];
        let paint = Paint {
            tokens: v.hl.get(i).map_or(&[][..], Vec::as_slice),
            emph: &[],
            base,
            em: Style::new(),
            cursor: if at_cursor && focused { cursor_range.clone() } else { None },
        };
        s.extend(skip(style::paint(&v.lines[i], &paint), shift));
        out.push(Line::from(style::fit(s, w, base)));
        out.extend(extras.get(&i).cloned().unwrap_or_default());
    }
    // lines removed from the end of the file
    if out.len() < h {
        removed_lines(v.lines.len(), &mut out);
    }
    if v.lines.is_empty() {
        out.push(Line::from("Empty file.".dark_gray()));
    }
    out.truncate(h);
    f.render_widget(Paragraph::new(out), area);
}

/// Title of the main area while the code view is open.
pub fn title(r: &Review) -> String {
    let Some(history) = &r.code else { return String::new() };
    let v = history.cur();
    let side = match v.side {
        crate::model::Side::Left => " · old version",
        crate::model::Side::Right => "",
    };
    let pos = if history.stack.len() > 1 {
        format!(" · {}/{}", history.at + 1, history.stack.len())
    } else {
        String::new()
    };
    format!(" 0 Code · {} · {}{side}{pos} ", v.path, v.status_label())
}
