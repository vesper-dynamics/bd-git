//! Comparisons read from Git's own patches, and changes made from them.
//!
//! A hunk keeps the exact bytes Git printed. Staging, unstaging or discarding
//! it hands those bytes back, so line endings, a missing final newline and
//! text in any encoding survive.
use crate::{
    ChangeKind, Comparison, DiffHunk, Error, FileDiff, Fingerprint, LineKind, RepoPath,
    diff::{EditOp, TextLine, rows},
    path::quote,
    process::{self, READ_LIMIT, fields, read_bounded},
    repository::{commit_id, exact_commit, open_trusted},
    status,
};
use std::{
    ffi::{OsStr, OsString},
    path::Path,
};

/// Settings that could change the shape of a patch are fixed here.
const FORMAT: [&str; 13] = [
    "--raw",
    "-p",
    "-z",
    "--full-index",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--no-relative",
    "--submodule=short",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--find-renames",
    "--ita-visible-in-index",
];

/// Largest patch that [`export`] returns.
const EXPORT_LIMIT: usize = 256 * 1024 * 1024;

fn arguments(command: &[&str], context: usize) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-c", "diff.suppressBlankEmpty=false"]
        .map(Into::into)
        .to_vec();
    args.extend(command.iter().map(Into::into));
    args.extend(FORMAT.iter().map(Into::into));
    args.push(format!("--unified={context}").into());
    args
}

/// Compare one file with the index or HEAD, token by token.
///
/// An unchanged file has no hunks. A conflicted file compares your side with
/// the file on disk and cannot be staged from the review.
pub fn diff_file(
    root: &Path,
    path: &RepoPath,
    comparison: Comparison,
    context: usize,
) -> Result<FileDiff, Error> {
    let (root, _) = open_trusted(root)?;
    compare(&root, path, comparison, context)
}

fn compare(
    root: &Path,
    path: &RepoPath,
    comparison: Comparison,
    context: usize,
) -> Result<FileDiff, Error> {
    let entry = status::entries(root, Some(path))?
        .into_iter()
        .find(|e| e.path == *path);
    if entry.as_ref().is_some_and(|e| e.is_conflicted()) {
        return crate::conflict::review(root, path, context);
    }
    let untracked = entry
        .as_ref()
        .is_some_and(|e| e.worktree == Some(ChangeKind::Untracked));
    let found = match comparison {
        Comparison::Worktree if untracked => {
            let mut args = arguments(&["diff", "--no-index"], context);
            args.extend(["--".into(), "/dev/null".into(), path.as_os_str().into()]);
            // Exit status 1 only says that the sides differ.
            read_bounded(root, &args, READ_LIMIT, &[0, 1])?
        }
        Comparison::Worktree => {
            let mut args = arguments(&["diff"], context);
            args.extend(["--".into(), path.as_os_str().into()]);
            read_bounded(root, &args, READ_LIMIT, &[0])?
        }
        Comparison::Staged => {
            let mut args = arguments(&["diff", "--cached"], context);
            args.extend(["--".into(), path.as_os_str().into()]);
            if let Some(original) = renamed_from(root, path)? {
                args.push(original.as_os_str().into());
            }
            read_bounded(root, &args, READ_LIMIT, &[0])?
        }
    };
    let mut diff = match found {
        None => FileDiff {
            oversized: true,
            change: entry.as_ref().and_then(|e| match comparison {
                Comparison::Worktree => e.worktree,
                Comparison::Staged => e.staged,
            }),
            ..empty(path.clone(), context)
        },
        Some(bytes) => parse(&bytes, context)?
            .into_iter()
            .find(|diff| diff.path == *path)
            .unwrap_or_else(|| empty(path.clone(), context)),
    };
    if untracked && comparison == Comparison::Worktree {
        diff.change = Some(ChangeKind::Untracked);
    }
    diff.comparison = Some(comparison);
    Ok(diff)
}

fn renamed_from(root: &Path, path: &RepoPath) -> Result<Option<RepoPath>, Error> {
    // Limiting the status to one path would hide where it came from.
    let args = [
        "diff",
        "--cached",
        "--name-status",
        "--find-renames",
        "--diff-filter=RC",
        "-z",
    ];
    let bytes = process::read(root, &args)?;
    let fields: Vec<&[u8]> = fields(&bytes).collect();
    for record in fields.chunks(3) {
        if let [_, from, to] = record
            && *to == path.as_bytes()
        {
            return RepoPath::new(*from).map(Some);
        }
    }
    Ok(None)
}

fn empty(path: RepoPath, context: usize) -> FileDiff {
    FileDiff {
        path,
        original: None,
        change: None,
        hunks: Vec::new(),
        additions: 0,
        deletions: 0,
        binary: false,
        oversized: false,
        modes: None,
        comparison: None,
        context,
        fingerprint: Fingerprint::of(b""),
    }
}

/// Compare a commit with its first parent, or with nothing for the first
/// commit. Everything it changed is listed, or the read fails.
pub fn diff_commit(root: &Path, id: &str, context: usize) -> Result<Vec<FileDiff>, Error> {
    let (root, _) = open_trusted(root)?;
    exact_commit(&root, id)?;
    let mut args = arguments(&["diff-tree", "-r", "--no-commit-id", "--root"], context);
    if let Ok(parent) = commit_id(&root, &format!("{id}^1")) {
        args.push(parent.into());
    }
    args.extend([id.into(), "--".into()]);
    let bytes = read_bounded(&root, &args, READ_LIMIT, &[0])?
        .ok_or_else(|| Error::refused("This commit is too large to show."))?;
    parse(&bytes, context)
}

/// Everything a stash holds, including untracked files saved with it.
pub fn diff_stash(root: &Path, id: &str, context: usize) -> Result<Vec<FileDiff>, Error> {
    let mut diffs = diff_commit(root, id, context)?;
    if let Ok(untracked) = commit_id(root, &format!("{id}^3")) {
        diffs.extend(diff_commit(root, &untracked, context)?);
    }
    Ok(diffs)
}

/// Read one patch section after another, in the order of the raw listing.
fn parse(bytes: &[u8], context: usize) -> Result<Vec<FileDiff>, Error> {
    let mut rest = bytes;
    let mut field = || {
        let end = rest.iter().position(|&b| b == 0)?;
        let (field, after) = rest.split_at(end);
        rest = &after[1..];
        Some(field)
    };
    let mut entries = Vec::new();
    while let Some(head) = field() {
        // An empty field separates the listing from the patch.
        if head.is_empty() {
            break;
        }
        let columns: Vec<&[u8]> = head.split(|&b| b == b' ').collect();
        let [old_mode, new_mode, _, _, code] = columns[..] else {
            return Err(Error::Status);
        };
        let first = RepoPath::new(field().ok_or(Error::Status)?)?;
        let code = *code.first().ok_or(Error::Status)?;
        let (original, path) = if matches!(code, b'R' | b'C') {
            (Some(first), RepoPath::new(field().ok_or(Error::Status)?)?)
        } else {
            (None, first)
        };
        let mode = |bytes: &[u8]| {
            String::from_utf8_lossy(bytes)
                .trim_start_matches(':')
                .to_owned()
        };
        let (old_mode, new_mode) = (mode(old_mode), mode(new_mode));
        let real = |mode: &str| mode.bytes().any(|b| b != b'0');
        let modes = (old_mode != new_mode && real(&old_mode) && real(&new_mode))
            .then_some((old_mode, new_mode));
        entries.push((path, original, ChangeKind::from_code(code), modes));
    }
    let mut input = Input(rest);
    let mut diffs = Vec::new();
    for (path, original, change, modes) in entries {
        let start = input.0;
        let mut diff = FileDiff {
            original,
            change,
            modes,
            ..empty(path, context)
        };
        // A file that became a link is printed as a removal and an addition.
        let sections = if change == Some(ChangeKind::TypeChanged) {
            2
        } else {
            1
        };
        for _ in 0..sections {
            input.section(&mut diff)?;
        }
        diff.fingerprint = Fingerprint::of(&start[..start.len() - input.0.len()]);
        diffs.push(diff);
    }
    if input.0.is_empty() {
        Ok(diffs)
    } else {
        Err(Error::Status)
    }
}

/// Unread patch bytes.
struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    /// The next line without its newline.
    fn line(&mut self) -> Option<&'a [u8]> {
        if self.0.is_empty() {
            return None;
        }
        let end = self
            .0
            .iter()
            .position(|&b| b == b'\n')
            .unwrap_or(self.0.len());
        let line = &self.0[..end];
        self.0 = self.0.get(end + 1..).unwrap_or_default();
        Some(line)
    }

    fn section(&mut self, diff: &mut FileDiff) -> Result<(), Error> {
        if !self
            .line()
            .is_some_and(|line| line.starts_with(b"diff --git "))
        {
            return Err(Error::Status);
        }
        while !self.0.is_empty() && !self.0.starts_with(b"diff --git ") {
            if self.0.starts_with(b"@@ ") {
                let hunk = self.hunk()?;
                for line in &hunk.lines {
                    let changed = line.kind != LineKind::Context;
                    diff.deletions += usize::from(changed && line.old_line.is_some());
                    diff.additions += usize::from(changed && line.new_line.is_some());
                }
                diff.hunks.push(hunk);
            } else if self
                .line()
                .is_some_and(|line| line.starts_with(b"Binary files "))
            {
                diff.binary = true;
            }
        }
        Ok(())
    }

    /// Exactly as many lines as the `@@` line announces.
    fn hunk(&mut self) -> Result<DiffHunk, Error> {
        let start = self.0;
        let header = self.line().ok_or(Error::Status)?;
        let header = String::from_utf8_lossy(header);
        let range = |sign: char| {
            let word = header.split(' ').find_map(|word| word.strip_prefix(sign))?;
            let (at, count) = word.split_once(',').unwrap_or((word, "1"));
            Some((at.parse::<usize>().ok()?, count.parse::<usize>().ok()?))
        };
        let (old_start, old_count) = range('-').ok_or(Error::Status)?;
        let (new_start, new_count) = range('+').ok_or(Error::Status)?;
        let (mut old, mut new, mut ops) = (Vec::new(), Vec::new(), Vec::new());
        let text = |line: &[u8]| TextLine {
            text: String::from_utf8_lossy(&line[1..]).into_owned(),
            terminated: true,
        };
        while old.len() < old_count || new.len() < new_count || self.0.starts_with(b"\\") {
            let line = self.line().ok_or(Error::Status)?;
            match line.first() {
                Some(b' ') => {
                    ops.push(EditOp::Equal(old.len(), new.len()));
                    old.push(text(line));
                    new.push(text(line));
                }
                Some(b'-') => {
                    ops.push(EditOp::Delete(old.len()));
                    old.push(text(line));
                }
                Some(b'+') => {
                    ops.push(EditOp::Insert(new.len()));
                    new.push(text(line));
                }
                // "\ No newline at end of file" belongs to the line before it.
                Some(b'\\') => {
                    let (on_old, on_new) = match ops.last() {
                        Some(EditOp::Delete(_)) => (true, false),
                        Some(EditOp::Insert(_)) => (false, true),
                        _ => (true, true),
                    };
                    for (side, applies) in [(&mut old, on_old), (&mut new, on_new)] {
                        if let Some(last) = side.last_mut().filter(|_| applies) {
                            last.terminated = false;
                        }
                    }
                }
                _ => return Err(Error::Status),
            }
        }
        Ok(DiffHunk {
            old_start,
            old_count,
            new_start,
            new_count,
            lines: rows(&ops, &old, &new, (old_start, new_start)),
            patch: start[..start.len() - self.0.len()].to_vec(),
        })
    }
}

/// Read the same comparison again and require that nothing changed.
pub(crate) fn recheck(root: &Path, diff: &FileDiff) -> Result<Comparison, Error> {
    let comparison = diff.comparison.ok_or(Error::Invalid)?;
    if diff.oversized
        || compare(root, &diff.path, comparison, diff.context).map_err(|_| Error::Stale)? != *diff
    {
        return Err(Error::Stale);
    }
    Ok(comparison)
}

/// Where a reviewed hunk is applied.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Apply {
    ToIndex,
    FromIndex,
    FromWorktree,
}

/// Arguments and input that make Git apply one reviewed hunk.
pub(crate) fn hunk_patch(
    diff: &FileDiff,
    index: usize,
    apply: Apply,
) -> Result<(Vec<&'static str>, Vec<u8>), Error> {
    let hunk = diff.hunks.get(index).ok_or(Error::Invalid)?;
    if !diff.has_separate_hunks() {
        return Err(Error::refused("Only the whole file can be changed here."));
    }
    let (old, new) = (quote("a/", &diff.path), quote("b/", &diff.path));
    let mode = "100644";
    // Adding or deleting a file must name it as such, or an empty file is left.
    let (extra, from, to) = match diff.change {
        Some(ChangeKind::Deleted) => (
            format!("deleted file mode {mode}\n"),
            old.as_str(),
            "/dev/null",
        ),
        Some(ChangeKind::Added | ChangeKind::Untracked) => {
            (format!("new file mode {mode}\n"), "/dev/null", new.as_str())
        }
        _ => (String::new(), old.as_str(), new.as_str()),
    };
    let mut patch = format!("diff --git {old} {new}\n{extra}--- {from}\n+++ {to}\n").into_bytes();
    patch.extend_from_slice(&hunk.patch);
    let mut args = vec!["apply", "--whitespace=nowarn"];
    if apply != Apply::FromWorktree {
        args.push("--cached");
    }
    if apply != Apply::ToIndex {
        args.push("--reverse");
    }
    if diff.context == 0 {
        args.push("--unidiff-zero");
    }
    args.push("-");
    Ok((args, patch))
}

fn apply_hunk(root: &Path, diff: &FileDiff, index: usize, apply: Apply) -> Result<(), Error> {
    let (args, patch) = hunk_patch(diff, index, apply)?;
    process::write(root, &args, &patch, None).map(drop)
}

/// Stage one reviewed hunk. [`Error::Stale`] means the file or its staged
/// version changed since the review, and nothing was written.
pub fn stage_hunk(root: &Path, diff: &FileDiff, hunk: usize) -> Result<(), Error> {
    let (root, _) = open_trusted(root)?;
    if diff.comparison != Some(Comparison::Worktree) {
        return Err(Error::Invalid);
    }
    recheck(&root, diff)?;
    crate::index::keep_staged(&root, &diff.path)?;
    if matches!(
        diff.change,
        Some(ChangeKind::Deleted | ChangeKind::Added | ChangeKind::Untracked)
    ) && hunk < diff.hunks.len()
    {
        // The only hunk is the whole file; this also keeps its real mode.
        return crate::index::add(&root, &[&diff.path]);
    }
    apply_hunk(&root, diff, hunk, Apply::ToIndex)
}

/// Unstage one reviewed hunk without touching the file on disk.
pub fn unstage_hunk(root: &Path, diff: &FileDiff, hunk: usize) -> Result<(), Error> {
    let (root, _) = open_trusted(root)?;
    if diff.comparison != Some(Comparison::Staged) {
        return Err(Error::Invalid);
    }
    recheck(&root, diff)?;
    if matches!(diff.change, Some(ChangeKind::Deleted | ChangeKind::Added))
        && hunk < diff.hunks.len()
    {
        return crate::index::unstage(&root, &diff.path);
    }
    crate::index::keep_staged(&root, &diff.path)?;
    apply_hunk(&root, diff, hunk, Apply::FromIndex)
}

/// What a patch file should contain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchSource {
    /// Unstaged changes of tracked files.
    Worktree,
    /// Staged changes.
    Staged,
    /// One commit with its message, by exact ID.
    Commit(String),
}

/// A complete patch, binary changes included, that Git can apply elsewhere.
pub fn export(root: &Path, source: &PatchSource) -> Result<Vec<u8>, Error> {
    let (root, _) = open_trusted(root)?;
    let plain = [
        "--binary",
        "--full-index",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-relative",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ];
    let mut args: Vec<&OsStr> = match source {
        PatchSource::Worktree => vec!["diff"],
        PatchSource::Staged => vec!["diff", "--cached"],
        PatchSource::Commit(id) => {
            exact_commit(&root, id)?;
            vec!["format-patch", "-1", "--stdout"]
        }
    }
    .into_iter()
    .map(OsStr::new)
    .collect();
    args.extend(plain.iter().map(OsStr::new));
    if let PatchSource::Commit(id) = source {
        args.push(OsStr::new(id));
    }
    let patch = read_bounded(&root, &args, EXPORT_LIMIT, &[0])?
        .ok_or_else(|| Error::refused("These changes are too large to export."))?;
    if patch.is_empty() {
        return Err(Error::refused("There are no changes to export."));
    }
    Ok(patch)
}
