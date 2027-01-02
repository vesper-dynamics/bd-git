//! Token-aware in-place inline diff engine shared by terminal and desktop views.
//!
//! Instead of duplicating every modified line as separate `-` and `+` rows,
//! [`diff_text`] pairs adjacent replacements and highlights the exact changed
//! code/word tokens in place (similar to GitComet / difftastic). Callers can
//! also expand [`LineKind::Modified`] rows into classic unified `-`/`+` pairs
//! via [`DiffHunk::to_unified_lines`].

/// Semantic role of one inline span inside a [`DiffLine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanKind {
    /// Identical text present in both versions.
    Unchanged,
    /// Token removed from the old version.
    Removed,
    /// Token inserted in the new version.
    Inserted,
}

/// One contiguous inline span inside a [`DiffLine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffSpan {
    /// Change classification for styling.
    pub kind: SpanKind,
    /// Exact UTF-8 slice for this span.
    pub text: String,
}

/// Row classification in a [`DiffHunk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// Unchanged context line.
    Context,
    /// Purely added line.
    Added,
    /// Purely removed line.
    Removed,
    /// Paired replacement line showing removed and inserted tokens in place.
    Modified,
}

/// One rendered diff row with optional old/new 1-based line numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// 1-based line number in the old text, if applicable.
    pub old_line: Option<usize>,
    /// 1-based line number in the new text, if applicable.
    pub new_line: Option<usize>,
    /// Row classification.
    pub kind: LineKind,
    /// Ordered inline spans making up this line.
    pub spans: Vec<DiffSpan>,
}

/// One contiguous change region with surrounding context lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    /// 1-based starting line in the old file.
    pub old_start: usize,
    /// Number of old lines covered by this hunk.
    pub old_count: usize,
    /// 1-based starting line in the new file.
    pub new_start: usize,
    /// Number of new lines covered by this hunk.
    pub new_count: usize,
    /// Ordered diff rows (using in-place [`LineKind::Modified`] for paired edits).
    pub lines: Vec<DiffLine>,
}

impl DiffHunk {
    /// Expand any in-place [`LineKind::Modified`] rows into classic `-`/`+` pairs
    /// for callers toggling between in-place and traditional unified diff views.
    pub fn to_unified_lines(&self) -> Vec<DiffLine> {
        let mut out = Vec::with_capacity(self.lines.len());
        for line in &self.lines {
            if line.kind != LineKind::Modified {
                out.push(line.clone());
                continue;
            }
            let old_spans: Vec<DiffSpan> = line
                .spans
                .iter()
                .filter(|s| s.kind != SpanKind::Inserted)
                .cloned()
                .collect();
            let new_spans: Vec<DiffSpan> = line
                .spans
                .iter()
                .filter(|s| s.kind != SpanKind::Removed)
                .cloned()
                .collect();
            out.push(DiffLine {
                old_line: line.old_line,
                new_line: None,
                kind: LineKind::Removed,
                spans: old_spans,
            });
            out.push(DiffLine {
                old_line: None,
                new_line: line.new_line,
                kind: LineKind::Added,
                spans: new_spans,
            });
        }
        out
    }

    /// Format this single hunk as a unified patch suitable for `git apply --cached`.
    pub fn to_patch(&self, path: &str) -> String {
        let unified = self.to_unified_lines();
        let old_count = unified.iter().filter(|l| l.old_line.is_some()).count();
        let new_count = unified.iter().filter(|l| l.new_line.is_some()).count();
        let old_start = if old_count == 0 { 0 } else { self.old_start };
        let new_start = if new_count == 0 { 0 } else { self.new_start };
        let mut patch = format!(
            "--- a/{path}\n+++ b/{path}\n@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        );
        for line in unified {
            let prefix = match line.kind {
                LineKind::Context | LineKind::Modified => ' ',
                LineKind::Added => '+',
                LineKind::Removed => '-',
            };
            patch.push(prefix);
            for span in &line.spans {
                patch.push_str(&span.text);
            }
            patch.push('\n');
        }
        patch
    }
}

/// Complete structured diff for one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// Repository-relative path.
    pub path: String,
    /// Ordered change hunks with surrounding context.
    pub hunks: Vec<DiffHunk>,
    /// Total added or modified new lines.
    pub additions: usize,
    /// Total removed or modified old lines.
    pub deletions: usize,
    /// True when either side contained NUL bytes or non-UTF-8 binary data.
    pub binary: bool,
    /// Fingerprint of the working-tree bytes when this unstaged diff was
    /// computed, used by `stage_hunk` to reject stale disk edits.
    pub worktree_fingerprint: Option<Fingerprint>,
    /// Context lines requested when this diff was computed.
    pub context: usize,
}

/// Content fingerprint that detects later edits; it is not cryptographic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint(u64);

impl Fingerprint {
    /// Fingerprint `bytes`. A missing file has the fingerprint of no bytes.
    pub fn of(bytes: &[u8]) -> Self {
        Self(fnv1a(bytes))
    }
}

/// Deterministic 64-bit FNV-1a hash.
pub(crate) fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

/// Split a line into code/word/whitespace/punctuation tokens so inline diffs
/// highlight whole identifiers and symbols cleanly rather than fragments.
fn tokenize(line: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let ch = line[i..].chars().next().unwrap_or('\0');
        i += ch.len_utf8();
        if ch.is_alphanumeric() || ch == '_' {
            while i < bytes.len() {
                let next = line[i..].chars().next().unwrap_or('\0');
                if next.is_alphanumeric() || next == '_' {
                    i += next.len_utf8();
                } else {
                    break;
                }
            }
        } else if ch.is_whitespace() {
            while i < bytes.len() {
                let next = line[i..].chars().next().unwrap_or('\0');
                if next.is_whitespace() {
                    i += next.len_utf8();
                } else {
                    break;
                }
            }
        }
        tokens.push(&line[start..i]);
    }
    tokens
}

/// Compute an LCS-based edit script between two slices, bounded for huge inputs.
fn diff_slices<T: Eq>(old: &[T], new: &[T]) -> Vec<EditOp> {
    // Strip common prefix and suffix first for fast O(N) common case.
    let mut prefix = 0;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < (old.len() - prefix)
        && suffix < (new.len() - prefix)
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mut ops = Vec::with_capacity(old.len() + new.len());
    for i in 0..prefix {
        ops.push(EditOp::Equal(i, i));
    }

    let old_mid = &old[prefix..old.len() - suffix];
    let new_mid = &new[prefix..new.len() - suffix];
    let n = old_mid.len();
    let m = new_mid.len();

    if n == 0 {
        for j in 0..m {
            ops.push(EditOp::Insert(prefix + j));
        }
    } else if m == 0 {
        for i in 0..n {
            ops.push(EditOp::Delete(prefix + i));
        }
    } else if n.saturating_mul(m) > 250_000 {
        // Safety fallback for gigantic files: keep bounded memory.
        for i in 0..n {
            ops.push(EditOp::Delete(prefix + i));
        }
        for j in 0..m {
            ops.push(EditOp::Insert(prefix + j));
        }
    } else {
        let cols = m + 1;
        let mut dp = vec![0u32; (n + 1) * cols];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i * cols + j] = if old_mid[i] == new_mid[j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if old_mid[i] == new_mid[j] {
                ops.push(EditOp::Equal(prefix + i, prefix + j));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                ops.push(EditOp::Delete(prefix + i));
                i += 1;
            } else {
                ops.push(EditOp::Insert(prefix + j));
                j += 1;
            }
        }
        while i < n {
            ops.push(EditOp::Delete(prefix + i));
            i += 1;
        }
        while j < m {
            ops.push(EditOp::Insert(prefix + j));
            j += 1;
        }
    }

    for k in 0..suffix {
        ops.push(EditOp::Equal(
            old.len() - suffix + k,
            new.len() - suffix + k,
        ));
    }
    ops
}

fn push_span(spans: &mut Vec<DiffSpan>, kind: SpanKind, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.kind == kind
    {
        last.text.push_str(text);
        return;
    }
    spans.push(DiffSpan {
        kind,
        text: text.to_owned(),
    });
}

/// Compute token-level inline spans for two paired lines.
/// Returns `None` if the lines share too few non-whitespace tokens to pair cleanly.
fn inline_pair(old_line: &str, new_line: &str) -> Option<Vec<DiffSpan>> {
    let old_toks = tokenize(old_line);
    let new_toks = tokenize(new_line);
    let ops = diff_slices(&old_toks, &new_toks);

    let mut matched_chars = 0usize;
    let total_chars = old_line.trim().len().max(new_line.trim().len()).max(1);
    let mut spans = Vec::new();
    for op in ops {
        match op {
            EditOp::Equal(i, _) => {
                if !old_toks[i].trim().is_empty() {
                    matched_chars += old_toks[i].len();
                }
                push_span(&mut spans, SpanKind::Unchanged, old_toks[i]);
            }
            EditOp::Delete(i) => push_span(&mut spans, SpanKind::Removed, old_toks[i]),
            EditOp::Insert(j) => push_span(&mut spans, SpanKind::Inserted, new_toks[j]),
        }
    }
    // Pair lines in-place when at least 30% of meaningful text is shared.
    if matched_chars * 10 >= total_chars * 3 {
        Some(spans)
    } else {
        None
    }
}

/// Compute a structured, token-aware in-place diff between `old` and `new`.
pub fn diff_text(path: impl Into<String>, old: &str, new: &str, context: usize) -> FileDiff {
    let path = path.into();
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let ops = diff_slices(&old_lines, &new_lines);

    // Convert raw edit ops into rich DiffLines, pairing Delete+Insert runs in place.
    let mut rows = Vec::new();
    let mut additions = 0usize;
    let mut deletions = 0usize;
    let mut idx = 0;

    while idx < ops.len() {
        match ops[idx] {
            EditOp::Equal(oi, ni) => {
                rows.push(DiffLine {
                    old_line: Some(oi + 1),
                    new_line: Some(ni + 1),
                    kind: LineKind::Context,
                    spans: vec![DiffSpan {
                        kind: SpanKind::Unchanged,
                        text: old_lines[oi].to_owned(),
                    }],
                });
                idx += 1;
            }
            EditOp::Delete(_) | EditOp::Insert(_) => {
                let mut dels = Vec::new();
                let mut ins = Vec::new();
                while idx < ops.len() {
                    match ops[idx] {
                        EditOp::Delete(oi) => {
                            dels.push(oi);
                            idx += 1;
                        }
                        EditOp::Insert(ni) => {
                            ins.push(ni);
                            idx += 1;
                        }
                        EditOp::Equal(_, _) => break,
                    }
                }
                deletions += dels.len();
                additions += ins.len();

                let pair_count = dels.len().min(ins.len());
                for k in 0..pair_count {
                    let oi = dels[k];
                    let ni = ins[k];
                    if let Some(spans) = inline_pair(old_lines[oi], new_lines[ni]) {
                        rows.push(DiffLine {
                            old_line: Some(oi + 1),
                            new_line: Some(ni + 1),
                            kind: LineKind::Modified,
                            spans,
                        });
                    } else {
                        rows.push(DiffLine {
                            old_line: Some(oi + 1),
                            new_line: None,
                            kind: LineKind::Removed,
                            spans: vec![DiffSpan {
                                kind: SpanKind::Removed,
                                text: old_lines[oi].to_owned(),
                            }],
                        });
                        rows.push(DiffLine {
                            old_line: None,
                            new_line: Some(ni + 1),
                            kind: LineKind::Added,
                            spans: vec![DiffSpan {
                                kind: SpanKind::Inserted,
                                text: new_lines[ni].to_owned(),
                            }],
                        });
                    }
                }
                for &oi in &dels[pair_count..] {
                    rows.push(DiffLine {
                        old_line: Some(oi + 1),
                        new_line: None,
                        kind: LineKind::Removed,
                        spans: vec![DiffSpan {
                            kind: SpanKind::Removed,
                            text: old_lines[oi].to_owned(),
                        }],
                    });
                }
                for &ni in &ins[pair_count..] {
                    rows.push(DiffLine {
                        old_line: None,
                        new_line: Some(ni + 1),
                        kind: LineKind::Added,
                        spans: vec![DiffSpan {
                            kind: SpanKind::Inserted,
                            text: new_lines[ni].to_owned(),
                        }],
                    });
                }
            }
        }
    }

    // Group changed rows with `context` surrounding unchanged lines into hunks.
    let changed: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(i, r)| (r.kind != LineKind::Context).then_some(i))
        .collect();
    if changed.is_empty() {
        return FileDiff {
            path,
            hunks: Vec::new(),
            additions: 0,
            deletions: 0,
            binary: false,
            worktree_fingerprint: None,
            context,
        };
    }

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for pos in changed {
        let start = pos.saturating_sub(context);
        let end = (pos + context + 1).min(rows.len());
        if let Some(last) = ranges.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            ranges.push((start, end));
        }
    }

    let mut hunks = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        let slice = rows[start..end].to_vec();
        let old_start = slice.iter().find_map(|r| r.old_line).unwrap_or(1);
        let new_start = slice.iter().find_map(|r| r.new_line).unwrap_or(1);
        let old_count = slice.iter().filter(|r| r.old_line.is_some()).count();
        let new_count = slice.iter().filter(|r| r.new_line.is_some()).count();
        hunks.push(DiffHunk {
            old_start,
            old_count,
            new_start,
            new_count,
            lines: slice,
        });
    }

    FileDiff {
        path,
        hunks,
        additions,
        deletions,
        binary: false,
        worktree_fingerprint: None,
        context,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_modified_lines_in_place_at_token_boundaries() {
        let old = "fn greet(name: &str) {\n    println!(\"Hello, {name}\");\n}\n";
        let new = "fn greet(user: &str) {\n    println!(\"Hello, {user}\");\n}\n";
        let diff = diff_text("src/lib.rs", old, new, 2);
        assert_eq!(diff.additions, 2);
        assert_eq!(diff.deletions, 2);
        assert_eq!(diff.hunks.len(), 1);
        let first = &diff.hunks[0].lines[0];
        assert_eq!(first.kind, LineKind::Modified);
        assert!(
            first
                .spans
                .iter()
                .any(|s| s.kind == SpanKind::Removed && s.text == "name")
        );
        assert!(
            first
                .spans
                .iter()
                .any(|s| s.kind == SpanKind::Inserted && s.text == "user")
        );

        let unified = diff.hunks[0].to_unified_lines();
        assert_eq!(unified[0].kind, LineKind::Removed);
        assert_eq!(unified[1].kind, LineKind::Added);
    }
}
