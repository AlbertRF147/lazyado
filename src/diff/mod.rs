//! Diff model used by both unified and side-by-side views.
//! The public types and signatures are a fixed contract; fill in the bodies.

use std::ops::Range;
use std::time::{Duration, Instant};

use similar::{Algorithm, ChangeTag, DiffOp, TextDiff, capture_diff_slices_deadline, group_diff_ops};

use crate::model::Side;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// Separator before a hunk; `header` holds the `@@ -a,b +c,d @@` text.
    HunkHeader,
    Context,
    Added,
    Removed,
    /// A removed line paired with an added line.
    Modified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// 1-based line number in its file.
    pub number: u32,
    /// Without the trailing newline; tabs are kept.
    pub text: String,
    /// Byte ranges of `text` that changed within a `Modified` pair.
    pub emphasis: Vec<Range<usize>>,
}

/// One aligned row of the side-by-side view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub kind: RowKind,
    pub header: Option<String>,
    pub left: Option<DiffLine>,
    pub right: Option<DiffLine>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileDiff {
    pub rows: Vec<Row>,
}

/// One line of the unified view. `row` indexes into `FileDiff::rows`, so the cursor
/// position survives switching view modes. A `Modified` row yields two lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifiedLine {
    /// `Context`, `Added`, `Removed` or `HunkHeader` (never `Modified`).
    pub kind: RowKind,
    pub row: usize,
    pub old_number: Option<u32>,
    pub new_number: Option<u32>,
    pub text: String,
    pub emphasis: Vec<Range<usize>>,
}

impl FileDiff {
    /// Diff two file versions keeping `context` unchanged lines around changes.
    pub fn compute(old: &str, new: &str, context: usize) -> FileDiff {
        let (a, b) = (split_lines(old), split_lines(new));
        let ops = capture_diff_slices_deadline(Algorithm::Myers, &a, &b, Some(Instant::now() + Duration::from_secs(2)));
        let mut rows = Vec::new();
        for group in group_diff_ops(ops, context) {
            let (first, last) = (group[0].old_range(), group[group.len() - 1].old_range());
            let (nfirst, nlast) = (group[0].new_range(), group[group.len() - 1].new_range());
            let header = format!(
                "@@ -{} +{} @@",
                hunk_range(first.start, last.end - first.start),
                hunk_range(nfirst.start, nlast.end - nfirst.start)
            );
            rows.push(Row {
                kind: RowKind::HunkHeader,
                header: Some(header),
                left: None,
                right: None,
            });
            let (mut dels, mut inss) = (Vec::new(), Vec::new());
            for op in &group {
                if let DiffOp::Equal { .. } = op {
                    flush(&mut rows, &mut dels, &mut inss, &a, &b);
                    for (o, n) in op.old_range().zip(op.new_range()) {
                        rows.push(Row {
                            kind: RowKind::Context,
                            header: None,
                            left: Some(line(o, a[o], &[])),
                            right: Some(line(n, b[n], &[])),
                        });
                    }
                } else {
                    dels.extend(op.old_range());
                    inss.extend(op.new_range());
                }
            }
            flush(&mut rows, &mut dels, &mut inss, &a, &b);
        }
        FileDiff { rows }
    }

    /// Within a block of changes, all removed lines precede all added lines.
    pub fn unified(&self) -> Vec<UnifiedLine> {
        let mut out = Vec::new();
        let mut adds = Vec::new();
        for (row, r) in self.rows.iter().enumerate() {
            match r.kind {
                RowKind::Added | RowKind::Modified => {
                    if let Some(d) = &r.right {
                        adds.push(unified_line(RowKind::Added, row, None, Some(d.number), d));
                    }
                }
                _ => {}
            }
            if matches!(r.kind, RowKind::Removed | RowKind::Modified)
                && let Some(d) = &r.left
            {
                out.push(unified_line(RowKind::Removed, row, Some(d.number), None, d));
            }
            if matches!(r.kind, RowKind::Context | RowKind::HunkHeader) {
                out.append(&mut adds);
            }
            match (r.kind, &r.left, &r.right) {
                (RowKind::HunkHeader, _, _) => out.push(UnifiedLine {
                    kind: RowKind::HunkHeader,
                    row,
                    old_number: None,
                    new_number: None,
                    text: r.header.clone().unwrap_or_default(),
                    emphasis: Vec::new(),
                }),
                (RowKind::Context, Some(l), Some(rt)) => out.push(UnifiedLine {
                    kind: RowKind::Context,
                    row,
                    old_number: Some(l.number),
                    new_number: Some(rt.number),
                    text: l.text.clone(),
                    emphasis: Vec::new(),
                }),
                _ => {}
            }
        }
        out.append(&mut adds);
        out
    }

    /// Row indices where each block of consecutive changed rows starts.
    pub fn change_starts(&self) -> Vec<usize> {
        let changed = |r: &Row| {
            matches!(
                r.kind,
                RowKind::Added | RowKind::Removed | RowKind::Modified
            )
        };
        (0..self.rows.len())
            .filter(|&i| changed(&self.rows[i]) && (i == 0 || !changed(&self.rows[i - 1])))
            .collect()
    }

    pub fn row_for(&self, side: Side, line: u32) -> Option<usize> {
        self.rows.iter().position(|r| {
            let d = match side {
                Side::Left => &r.left,
                Side::Right => &r.right,
            };
            d.as_ref().is_some_and(|d| d.number == line)
        })
    }

    /// Rows where either side contains `query` (smart case: case-insensitive unless
    /// the query has an uppercase letter). Empty query matches nothing.
    pub fn search(&self, query: &str) -> Vec<usize> {
        if query.is_empty() {
            return Vec::new();
        }
        let smart = query.chars().any(char::is_uppercase);
        let needle = if smart {
            query.to_string()
        } else {
            query.to_lowercase()
        };
        let hit = |text: &str| {
            if smart {
                text.contains(&needle)
            } else {
                text.to_lowercase().contains(&needle)
            }
        };
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                [&r.left, &r.right]
                    .into_iter()
                    .flatten()
                    .any(|d| hit(&d.text))
            })
            .map(|(i, _)| i)
            .collect()
    }
}

fn split_lines(s: &str) -> Vec<&str> {
    s.split_inclusive('\n').collect()
}

fn display_line(s: &str) -> &str {
    let s = s.strip_suffix('\n').unwrap_or(s);
    s.strip_suffix('\r').unwrap_or(s)
}

fn hunk_range(start: usize, len: usize) -> String {
    if len == 0 {
        format!("{start},0")
    } else {
        format!("{},{len}", start + 1)
    }
}

fn line(index: usize, text: &str, emphasis: &[Range<usize>]) -> DiffLine {
    DiffLine {
        number: index as u32 + 1,
        text: display_line(text).to_string(),
        emphasis: emphasis.to_vec(),
    }
}

fn unified_line(
    kind: RowKind,
    row: usize,
    old_number: Option<u32>,
    new_number: Option<u32>,
    d: &DiffLine,
) -> UnifiedLine {
    UnifiedLine {
        kind,
        row,
        old_number,
        new_number,
        text: d.text.clone(),
        emphasis: d.emphasis.clone(),
    }
}

/// Emit the buffered block of changes: pairs become `Modified` rows, leftovers stay plain.
fn flush(
    rows: &mut Vec<Row>,
    dels: &mut Vec<usize>,
    inss: &mut Vec<usize>,
    a: &[&str],
    b: &[&str],
) {
    for i in 0..dels.len().max(inss.len()) {
        let (o, n) = (dels.get(i).copied(), inss.get(i).copied());
        let (kind, left, right) = match (o, n) {
            (Some(o), Some(n)) => {
                let (le, re) = emphasis(display_line(a[o]), display_line(b[n]));
                (
                    RowKind::Modified,
                    Some(line(o, a[o], &le)),
                    Some(line(n, b[n], &re)),
                )
            }
            (Some(o), None) => (RowKind::Removed, Some(line(o, a[o], &[])), None),
            (None, Some(n)) => (RowKind::Added, None, Some(line(n, b[n], &[]))),
            (None, None) => unreachable!(),
        };
        rows.push(Row {
            kind,
            header: None,
            left,
            right,
        });
        for (index, lines, side) in [(o, a, "old"), (n, b, "new")] {
            if let Some(index) = index
                && !lines[index].ends_with('\n')
            {
                rows.push(Row {
                    kind: RowKind::HunkHeader,
                    header: Some(format!("\\ No newline at end of {side} file")),
                    left: None,
                    right: None,
                });
            }
        }
    }
    dels.clear();
    inss.clear();
}

/// Word-level changed byte ranges on each side of a modified line.
fn emphasis(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    if old.len().max(new.len()) > 10_000 {
        let whole = |s: &str| std::iter::once(0..s.len()).filter(|r| !r.is_empty()).collect();
        return (whole(old), whole(new));
    }
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let (mut lo, mut ro) = (0, 0);
    for change in TextDiff::from_words(old, new).iter_all_changes() {
        let len = change.value().len();
        match change.tag() {
            ChangeTag::Equal => {
                lo += len;
                ro += len;
            }
            ChangeTag::Delete => {
                push_range(&mut left, lo..lo + len);
                lo += len;
            }
            ChangeTag::Insert => {
                push_range(&mut right, ro..ro + len);
                ro += len;
            }
        }
    }
    (left, right)
}

fn push_range(ranges: &mut Vec<Range<usize>>, r: Range<usize>) {
    match ranges.last_mut() {
        Some(last) if last.end == r.start => last.end = r.end,
        _ => ranges.push(r),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_is_empty_but_line_ending_changes_are_reviewable() {
        assert!(FileDiff::compute("a\nb\n", "a\nb\n", 3).rows.is_empty());
        assert!(!FileDiff::compute("a\r\nb\r\n", "a\nb\n", 3).rows.is_empty());
        let diff = FileDiff::compute("a\nb", "a\nb\n", 3);
        assert!(diff.rows.iter().any(|r| r.header.as_deref() == Some("\\ No newline at end of old file")));
    }

    #[test]
    fn added_file_is_all_added_under_one_header() {
        let d = FileDiff::compute("", "x\ny\n", 3);
        assert_eq!(d.rows[0].kind, RowKind::HunkHeader);
        assert_eq!(d.rows[0].header.as_deref(), Some("@@ -0,0 +1,2 @@"));
        assert!(d.rows[1..].iter().all(|r| r.kind == RowKind::Added));
        assert_eq!(d.change_starts(), vec![1]);
    }

    #[test]
    fn modified_line_has_word_emphasis_on_char_boundaries() {
        let d = FileDiff::compute("let café = 1;\n", "let cafè = 2;\n", 0);
        let row = d.rows.iter().find(|r| r.kind == RowKind::Modified).unwrap();
        let (l, r) = (row.left.as_ref().unwrap(), row.right.as_ref().unwrap());
        assert_eq!(l.number, 1);
        for range in l.emphasis.iter().chain(&r.emphasis) {
            assert!(l.text.get(range.clone()).is_some() || r.text.get(range.clone()).is_some());
        }
        assert_eq!(
            l.emphasis
                .iter()
                .map(|r| &l.text[r.clone()])
                .collect::<Vec<_>>(),
            ["café", "1;"]
        );
    }

    #[test]
    fn unified_lists_removals_before_additions_in_a_block() {
        let d = FileDiff::compute("a\nb\nc\n", "x\nc\n", 0);
        let kinds: Vec<_> = d
            .unified()
            .iter()
            .map(|l| (l.kind, l.text.clone()))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (RowKind::HunkHeader, "@@ -1,2 +1,1 @@".into()),
                (RowKind::Removed, "a".into()),
                (RowKind::Removed, "b".into()),
                (RowKind::Added, "x".into()),
            ]
        );
    }

    #[test]
    fn search_is_smart_case_and_row_lookup_uses_line_numbers() {
        let d = FileDiff::compute("one\nTwo\n", "one\ntwo\nthree\n", 0);
        assert!(d.search("").is_empty());
        assert_eq!(
            d.search("two"),
            vec![
                d.rows
                    .iter()
                    .position(|r| r.kind == RowKind::Modified)
                    .unwrap()
            ]
        );
        assert!(d.search("Two").len() == 1);
        assert_eq!(
            d.row_for(Side::Right, 3),
            d.rows.iter().position(|r| r.kind == RowKind::Added)
        );
    }
}
