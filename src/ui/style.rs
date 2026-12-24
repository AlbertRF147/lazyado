//! Styled text helpers shared by the diff, code and comment renderers.

use std::ops::Range;

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use unicode_width::UnicodeWidthChar;

use crate::highlight::Token;

pub struct Paint<'a> {
    pub tokens: &'a [Token],
    pub emph: &'a [Range<usize>],
    pub base: Style,
    /// Style patched over emphasized ranges (word-level diff background).
    pub em: Style,
    /// Byte range drawn reversed (the symbol cursor).
    pub cursor: Option<Range<usize>>,
}

/// Text split into spans. Syntax colors override the foreground of `base`; emphasized
/// ranges add the `em` background underneath; tabs are expanded.
pub fn paint(text: &str, p: &Paint) -> Vec<Span<'static>> {
    let mut out: Vec<Span<'static>> = vec![];
    let mut acc = String::new();
    let mut cur: Option<Style> = None;
    for (i, ch) in text.char_indices() {
        let mut st = p.base;
        if let Some(t) = p.tokens.iter().find(|t| t.range.contains(&i)) {
            st = st.fg(ratatui::style::Color::Rgb(t.rgb.0, t.rgb.1, t.rgb.2));
        }
        if p.emph.iter().any(|r| r.contains(&i)) {
            st = st.patch(p.em);
        }
        if p.cursor.as_ref().is_some_and(|r| r.contains(&i)) {
            st = st.add_modifier(Modifier::REVERSED);
        }
        if cur != Some(st) {
            if let Some(c) = cur.filter(|_| !acc.is_empty()) {
                out.push(Span::styled(std::mem::take(&mut acc), c));
            }
            cur = Some(st);
        }
        if ch == '\t' {
            acc.push_str("    ");
        } else {
            acc.push(ch);
        }
    }
    if let (Some(c), false) = (cur, acc.is_empty()) {
        out.push(Span::styled(acc, c));
    }
    out
}

/// Truncate or pad spans to exactly `w` columns; padding gets `pad`.
pub fn fit(spans: Vec<Span<'static>>, w: usize, pad: Style) -> Vec<Span<'static>> {
    let mut out = vec![];
    let mut used = 0;
    'outer: for s in spans {
        let mut acc = String::new();
        for ch in s.content.chars() {
            let cw = ch.width().unwrap_or(0);
            if used + cw > w {
                out.push(Span::styled(acc, s.style));
                break 'outer;
            }
            acc.push(ch);
            used += cw;
        }
        out.push(Span::styled(acc, s.style));
    }
    if used < w {
        out.push(Span::styled(" ".repeat(w - used), pad));
    }
    out
}

/// Greedy word wrap to `width` columns; keeps explicit line breaks and splits long words.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for line in text.lines() {
        let mut cur = String::new();
        let mut used = 0;
        for word in line.split(' ') {
            let ww: usize = word.chars().map(|c| c.width().unwrap_or(0)).sum();
            let sep = usize::from(used > 0);
            if used + sep + ww <= width {
                if sep == 1 {
                    cur.push(' ');
                }
                cur.push_str(word);
                used += sep + ww;
                continue;
            }
            if used > 0 {
                out.push(std::mem::take(&mut cur));
                used = 0;
            }
            for ch in word.chars() {
                let cw = ch.width().unwrap_or(0);
                if used + cw > width {
                    out.push(std::mem::take(&mut cur));
                    used = 0;
                }
                cur.push(ch);
                used += cw;
            }
        }
        out.push(cur);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// `2026-12-18T10:05:00Z` → `2026-12-18 10:05`; anything else unchanged.
pub fn pretty_date(d: &str) -> String {
    match (d.get(..10), d.get(10..11), d.get(11..16)) {
        (Some(date), Some("T"), Some(time)) => format!("{date} {time}"),
        _ => d.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use ratatui::style::Color;

    use super::*;

    #[test]
    fn syntax_color_and_diff_emphasis_combine() {
        let tokens = [Token { range: 0..3, rgb: (1, 2, 3) }];
        let emph = std::slice::from_ref(&(0..2));
        let p = Paint { tokens: &tokens, emph, base: Style::new().bg(Color::Red), em: Style::new().bg(Color::Blue), cursor: None };
        let spans = paint("let x", &p);
        assert_eq!(spans[0].content, "le");
        assert_eq!((spans[0].style.fg, spans[0].style.bg), (Some(Color::Rgb(1, 2, 3)), Some(Color::Blue)));
        assert_eq!((spans[1].style.fg, spans[1].style.bg), (Some(Color::Rgb(1, 2, 3)), Some(Color::Red)));
    }
}
