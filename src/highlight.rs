//! Syntax highlighting. The public types and signatures are a fixed contract; fill in the body.

use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

use syntect::easy::HighlightLines;
use syntect::highlighting::Theme;
use syntect::parsing::SyntaxSet;
use two_face::theme::EmbeddedThemeName;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// Byte range within the line.
    pub range: Range<usize>,
    pub rgb: (u8, u8, u8),
}

/// Lines longer than this are left unhighlighted.
const MAX_LINE_BYTES: usize = 2_000;
/// Only this many lines of a file are highlighted; the rest are left plain.
const MAX_LINES: usize = 5_000;
/// Files larger than this are not highlighted at all.
const MAX_FILE_BYTES: usize = 1024 * 1024;
const THEME: EmbeddedThemeName = EmbeddedThemeName::OneHalfDark;

struct Assets {
    syntaxes: SyntaxSet,
    theme: Theme,
}

fn assets() -> &'static Assets {
    static ASSETS: OnceLock<Assets> = OnceLock::new();
    ASSETS.get_or_init(|| Assets {
        syntaxes: two_face::syntax::extra_no_newlines(),
        theme: two_face::theme::extra().get(THEME).clone(),
    })
}

/// Tokens for each line of `text`, split like `str::lines`. The language comes from the
/// extension of `path`. Colors suit a dark background. Unknown languages yield no tokens.
pub fn highlight(path: &str, text: &str) -> Vec<Vec<Token>> {
    let mut out: Vec<Vec<Token>> = text.lines().map(|_| Vec::new()).collect();
    if text.len() > MAX_FILE_BYTES {
        return out;
    }
    let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) else {
        return out;
    };
    let assets = assets();
    let Some(syntax) = assets.syntaxes.find_syntax_by_extension(ext) else {
        return out;
    };

    let mut hl = HighlightLines::new(syntax, &assets.theme);
    for (idx, line) in text.lines().take(MAX_LINES).enumerate() {
        // Skipped lines don't feed the parser, so highlighting resumes from the state
        // left by the last highlighted line.
        if line.len() > MAX_LINE_BYTES {
            continue;
        }
        let Ok(pieces) = hl.highlight_line(line, &assets.syntaxes) else {
            continue;
        };
        let mut start = 0;
        let mut tokens = Vec::with_capacity(pieces.len());
        for (style, piece) in pieces {
            let end = start + piece.len();
            if end > start {
                let c = style.foreground;
                tokens.push(Token {
                    range: start..end,
                    rgb: (c.r, c.g, c.b),
                });
            }
            start = end;
        }
        out[idx] = tokens;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn distinct_colors(path: &str, text: &str) -> usize {
        let mut colors: Vec<(u8, u8, u8)> = highlight(path, text)
            .iter()
            .flatten()
            .map(|t| t.rgb)
            .collect();
        colors.sort();
        colors.dedup();
        colors.len()
    }

    #[test]
    fn required_languages_produce_multiple_colors() {
        let samples = [
            (
                "a.cs",
                "using System;\npublic class A { public int X = 1; // hi\n}\n",
            ),
            (
                "a.ts",
                "const x: number = 1; // hi\nfunction f(s: string) { return \"a\"; }\n",
            ),
            (
                "a.tsx",
                "const C = () => <div className=\"a\">{1}</div>; // hi\n",
            ),
            (
                "a.js",
                "const x = 1; // hi\nfunction f(s) { return 'a'; }\n",
            ),
            ("a.css", "body { color: red; } /* hi */\n"),
            ("a.scss", "$c: red;\n.a { color: $c; .b { margin: 0; } }\n"),
            ("a.py", "def f(x):\n    return 'a' + str(1)  # hi\n"),
        ];
        for (path, text) in samples {
            assert!(
                distinct_colors(path, text) > 1,
                "{path} should have several colors"
            );
        }
    }

    #[test]
    fn unknown_extension_yields_no_tokens() {
        let out = highlight("notes.unknownext", "a\nb\n");
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(Vec::is_empty));
    }

    #[test]
    fn crlf_ranges_exclude_line_endings_and_stay_on_char_boundaries() {
        let text = "let s = \"héllo\";\r\nlet t = 2;\r\n";
        let out = highlight("a.ts", text);
        assert_eq!(out.len(), 2);
        let first = "let s = \"héllo\";";
        for tok in &out[0] {
            assert!(tok.range.end <= first.len());
            assert!(first.is_char_boundary(tok.range.start));
            assert!(first.is_char_boundary(tok.range.end));
        }
        let covered: usize = out[0].iter().map(|t| t.range.len()).sum();
        assert_eq!(covered, first.len());
    }

    #[test]
    fn very_long_lines_are_skipped() {
        let long = format!("let s = \"{}\";", "x".repeat(MAX_LINE_BYTES));
        let text = format!("{long}\nlet t = 1;\n");
        let out = highlight("a.ts", &text);
        assert!(out[0].is_empty());
        assert!(!out[1].is_empty());
    }
}
