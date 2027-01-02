//! Token-aware in-place inline diff engine shared by terminal and desktop views.
//!
//! Instead of duplicating every modified line as separate `-` and `+` rows,
//! [`diff_text`] pairs adjacent replacements and highlights the exact changed
//! code/word tokens in place (similar to GitComet / difftastic). Callers can
//! also expand [`LineKind::Modified`] rows into classic unified `-`/`+` pairs
//! via [`DiffHunk::to_unified_lines`].
use crate::{ChangeKind, Comparison, RepoPath};
use std::borrow::Cow;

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
    /// Text of this span. Bytes that are not UTF-8 are replaced; the exact
    /// bytes stay with the hunk for staging.
    pub text: String,
}

impl DiffSpan {
    /// Text that is safe to draw. Changed carriage returns become visible, and
    /// those shared by both sides, as in any CRLF file, are left out.
    pub fn display(&self) -> Cow<'_, str> {
        if !self.text.chars().any(|c| c.is_control() && c != '\t') {
            return Cow::Borrowed(&self.text);
        }
        let shown = |c: char| match c {
            '\r' if self.kind == SpanKind::Unchanged => None,
            '\r' => Some('␍'),
            '\t' => Some(c),
            c if c.is_control() => Some('�'),
            c => Some(c),
        };
        Cow::Owned(self.text.chars().filter_map(shown).collect())
    }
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
    /// The old side is the last line of its file and has no final newline.
    pub old_unterminated: bool,
    /// The new side is the last line of its file and has no final newline.
    pub new_unterminated: bool,
}

impl DiffLine {
    /// What to say about the end of the file, if this line is the last one and
    /// a final newline is missing on a side.
    pub fn ending(&self) -> Option<&'static str> {
        match (self.old_unterminated, self.new_unterminated, self.kind) {
            (false, false, _) => None,
            (true, false, LineKind::Modified) => Some("final newline added"),
            (false, true, LineKind::Modified) => Some("final newline removed"),
            _ => Some("no final newline"),
        }
    }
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
    /// Git's own bytes for this hunk, from its `@@` line on.
    pub(crate) patch: Vec<u8>,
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
                old_unterminated: line.old_unterminated,
                new_unterminated: false,
            });
            out.push(DiffLine {
                old_line: None,
                new_line: line.new_line,
                kind: LineKind::Added,
                spans: new_spans,
                old_unterminated: false,
                new_unterminated: line.new_unterminated,
            });
        }
        out
    }
}

/// Complete structured diff for one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// Repository-relative path.
    pub path: RepoPath,
    /// Where a renamed or copied file came from.
    pub original: Option<RepoPath>,
    /// What happened to the file, or None for two unrelated texts.
    pub change: Option<ChangeKind>,
    /// Ordered change hunks with surrounding context.
    pub hunks: Vec<DiffHunk>,
    /// Total added or modified new lines.
    pub additions: usize,
    /// Total removed or modified old lines.
    pub deletions: usize,
    /// True when Git treats either side as binary data.
    pub binary: bool,
    /// True when the change is too long to show.
    pub oversized: bool,
    /// Old and new file modes, such as `100644` and `100755`, if they differ.
    pub modes: Option<(String, String)>,
    /// The worktree comparison this came from. Only these can be staged,
    /// unstaged or discarded from a review.
    pub comparison: Option<Comparison>,
    /// Context lines requested when this diff was computed.
    pub context: usize,
    /// Identifies both compared contents, including binary ones.
    pub(crate) fingerprint: Fingerprint,
}

impl FileDiff {
    /// Whether single hunks can be staged, unstaged or discarded. Otherwise
    /// only the whole file can.
    pub fn has_separate_hunks(&self) -> bool {
        self.comparison.is_some()
            && !self.binary
            && !self.oversized
            && !self.hunks.is_empty()
            && self.change != Some(ChangeKind::TypeChanged)
    }

    /// A short explanation when there are no lines to show.
    pub fn note(&self) -> Option<String> {
        if self.oversized {
            return Some("This change is too long to show.".into());
        }
        if self.binary {
            return Some("Binary file changed.".into());
        }
        let modes = self
            .modes
            .as_ref()
            .map(|(old, new)| format!("Mode changed from {old} to {new}."));
        modes.or_else(|| {
            self.hunks
                .is_empty()
                .then(|| match (&self.original, self.change) {
                    (Some(original), _) => format!("Renamed from {original} without changes."),
                    (_, Some(ChangeKind::Added | ChangeKind::Untracked)) => {
                        "Empty file added.".into()
                    }
                    (_, Some(ChangeKind::Deleted)) => "Empty file deleted.".into(),
                    _ => "No differences in content.".into(),
                })
        })
    }
}

/// Content fingerprint that detects later edits; it is not cryptographic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint(u64);

impl Fingerprint {
    /// Fingerprint `bytes`.
    pub fn of(bytes: &[u8]) -> Self {
        let mut hash = Fnv::default();
        hash.add(bytes);
        Self(hash.finish())
    }
}

/// Deterministic 64-bit FNV-1a hash, fed in pieces.
pub(crate) struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Self(0xcbf29ce484222325)
    }
}

impl Fnv {
    pub(crate) fn add(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        }
    }

    pub(crate) fn finish(&self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditOp {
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

/// One line of a file and whether a newline ends it.
#[derive(PartialEq, Eq)]
pub(crate) struct TextLine {
    pub text: String,
    pub terminated: bool,
}

fn split(text: &str) -> Vec<TextLine> {
    text.split_inclusive('\n')
        .map(|line| TextLine {
            text: line.strip_suffix('\n').unwrap_or(line).to_owned(),
            terminated: line.ends_with('\n'),
        })
        .collect()
}

/// Turn an edit script into rows, pairing similar replaced lines in place.
/// `first` holds the line numbers of the first old and new line.
pub(crate) fn rows(
    ops: &[EditOp],
    old: &[TextLine],
    new: &[TextLine],
    first: (usize, usize),
) -> Vec<DiffLine> {
    let row = |old_at: Option<usize>, new_at: Option<usize>, kind, spans| DiffLine {
        old_line: old_at.map(|i| i + first.0),
        new_line: new_at.map(|i| i + first.1),
        kind,
        spans,
        old_unterminated: old_at.is_some_and(|i| !old[i].terminated),
        new_unterminated: new_at.is_some_and(|i| !new[i].terminated),
    };
    let whole = |kind, text: &str| {
        vec![DiffSpan {
            kind,
            text: text.to_owned(),
        }]
    };
    let removed = |i: usize| {
        row(
            Some(i),
            None,
            LineKind::Removed,
            whole(SpanKind::Removed, &old[i].text),
        )
    };
    let added = |i: usize| {
        row(
            None,
            Some(i),
            LineKind::Added,
            whole(SpanKind::Inserted, &new[i].text),
        )
    };
    let mut rows = Vec::new();
    for run in ops.chunk_by(|a, b| matches!(a, EditOp::Equal(..)) == matches!(b, EditOp::Equal(..)))
    {
        let (mut dels, mut ins) = (Vec::new(), Vec::new());
        for op in run {
            match *op {
                EditOp::Equal(o, n) => rows.push(row(
                    Some(o),
                    Some(n),
                    LineKind::Context,
                    whole(SpanKind::Unchanged, &old[o].text),
                )),
                EditOp::Delete(i) => dels.push(i),
                EditOp::Insert(i) => ins.push(i),
            }
        }
        let pairs = dels.len().min(ins.len());
        for (&o, &n) in dels.iter().zip(&ins) {
            if let Some(spans) = inline_pair(&old[o].text, &new[n].text) {
                rows.push(row(Some(o), Some(n), LineKind::Modified, spans));
            } else {
                rows.extend([removed(o), added(n)]);
            }
        }
        rows.extend(dels[pairs..].iter().map(|&i| removed(i)));
        rows.extend(ins[pairs..].iter().map(|&i| added(i)));
    }
    rows
}

/// Compute a structured, token-aware in-place diff between two texts, such as
/// two sides of a conflict. It cannot be staged.
pub fn diff_text(path: RepoPath, old: &str, new: &str, context: usize) -> FileDiff {
    let (old_lines, new_lines) = (split(old), split(new));
    let ops = diff_slices(&old_lines, &new_lines);
    let rows = rows(&ops, &old_lines, &new_lines, (1, 1));
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (at, _) in rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.kind != LineKind::Context)
    {
        let (start, end) = (
            at.saturating_sub(context),
            (at + context + 1).min(rows.len()),
        );
        match ranges.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => ranges.push((start, end)),
        }
    }
    let hunks = ranges
        .into_iter()
        .map(|(start, end)| {
            let lines = rows[start..end].to_vec();
            DiffHunk {
                old_start: lines.iter().find_map(|r| r.old_line).unwrap_or(0),
                old_count: lines.iter().filter(|r| r.old_line.is_some()).count(),
                new_start: lines.iter().find_map(|r| r.new_line).unwrap_or(0),
                new_count: lines.iter().filter(|r| r.new_line.is_some()).count(),
                lines,
                patch: Vec::new(),
            }
        })
        .collect();
    FileDiff {
        path,
        original: None,
        change: None,
        hunks,
        additions: ops
            .iter()
            .filter(|op| matches!(op, EditOp::Insert(_)))
            .count(),
        deletions: ops
            .iter()
            .filter(|op| matches!(op, EditOp::Delete(_)))
            .count(),
        binary: false,
        oversized: false,
        modes: None,
        comparison: None,
        context,
        fingerprint: Fingerprint::of(&[old.as_bytes(), b"\0", new.as_bytes()].concat()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_modified_lines_in_place_at_token_boundaries() {
        let old = "fn greet(name: &str) {\n    println!(\"Hello, {name}\");\n}\n";
        let new = "fn greet(user: &str) {\n    println!(\"Hello, {user}\");\n}\n";
        let diff = diff_text("src/lib.rs".try_into().unwrap(), old, new, 2);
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
