//! Local Git inspection, in-place inline diffs, and explicit repository actions
//! for Baby Dragon terminal (`spool`) and desktop (`bd-vcs`) applications.
#![deny(missing_docs)]

mod diff;
mod read;
pub mod workflow;
pub use diff::{
    DiffHunk, DiffLine, DiffSpan, FileDiff, Fingerprint, LineKind, SpanKind, diff_text,
};
use read::{read_disk_file, read_head_blob, read_index_blob};

use std::{
    collections::BTreeMap,
    io::Write,
    path::{Component, Path, PathBuf},
    process::Stdio,
};

const MAX_DIFF_BYTES: usize = 512 * 1024;

/// One read of a trusted worktree. Counts refer to status entries and can overlap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Short display name or None for detached HEAD. Never use this lossy label for writes.
    pub branch: Option<String>,
    /// Full object ID or None for an unborn branch.
    pub head: Option<String>,
    /// Changes from HEAD to the index.
    pub staged: usize,
    /// Changes from the index to disk, including untracked files.
    pub worktree: usize,
}

/// Which two sides of a worktree a file comparison reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    /// The index against the file on disk, including untracked files.
    Worktree,
    /// HEAD against the index.
    Staged,
}

/// Classification of a file change in the index or working tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// Newly added file.
    Added,
    /// Modified file content or mode.
    Modified,
    /// Deleted file.
    Deleted,
    /// Renamed or copied file.
    Renamed,
    /// Untracked file on disk.
    Untracked,
}

impl ChangeKind {
    /// Single-character status code (`A`, `M`, `D`, `R`, `?`).
    pub const fn code(self) -> char {
        match self {
            Self::Added => 'A',
            Self::Modified => 'M',
            Self::Deleted => 'D',
            Self::Renamed => 'R',
            Self::Untracked => '?',
        }
    }
}

/// One changed path in a repository snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// Repository-relative UTF-8 path.
    pub path: String,
    /// Staged change (HEAD -> index), if any.
    pub staged: Option<ChangeKind>,
    /// Unstaged working-tree change (index -> disk), if any.
    pub worktree: Option<ChangeKind>,
}

/// Local branch metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchInfo {
    /// Short branch name (e.g. `"main"`).
    pub name: String,
    /// True if HEAD currently points to this branch.
    pub current: bool,
    /// Target commit object ID, if resolved.
    pub target: Option<String>,
}

/// Compact summary of one commit in repository history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitSummary {
    /// Full hex object ID.
    pub id: String,
    /// Short 7-character hex prefix.
    pub short_id: String,
    /// First line of the commit message.
    pub summary: String,
    /// Commit author display name.
    pub author: String,
    /// Author Unix timestamp in seconds.
    pub timestamp: i64,
}

/// Full read-only snapshot of a trusted local Git worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// Summary counts and HEAD/branch identity.
    pub status: Status,
    /// Sorted list of staged, unstaged, and untracked files.
    pub files: Vec<FileEntry>,
    /// Local branches sorted with the active branch first.
    pub branches: Vec<BranchInfo>,
    /// Most recent commits reachable from HEAD.
    pub commits: Vec<CommitSummary>,
}

/// Inspection or operation failure. A failed query never produces a clean status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Could not open the supplied repository.
    Open,
    /// Bare repository or a path other than the worktree root.
    Root,
    /// HEAD could not be read.
    Head,
    /// Incomplete status or history comparison.
    Status,
    /// Supplied path, branch name, or commit message was invalid.
    Invalid,
    /// Working-tree file changed on disk since the diff being staged was computed.
    Stale,
    /// Explicit Git mutation command failed.
    Command,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Open => "the repository could not be opened",
            Self::Root => "the path is not the root of a Git worktree",
            Self::Head => "HEAD or the commit could not be read",
            Self::Status => "the repository could not be read completely",
            Self::Invalid => "the request is not valid for this repository",
            Self::Stale => "the repository changed since it was reviewed",
            Self::Command => "Git reported a failure",
        })
    }
}

impl std::error::Error for Error {}

fn open_trusted(root: &Path) -> Result<(PathBuf, gix::Repository), Error> {
    let canonical = root.canonicalize().map_err(|_| Error::Open)?;
    let options = gix::open::Options::isolated().bail_if_untrusted(true);
    let repo = gix::open_opts(&canonical, options).map_err(|_| Error::Open)?;
    let worktree = repo.workdir().ok_or(Error::Root)?;
    if worktree.canonicalize().map_err(|_| Error::Root)? != canonical {
        return Err(Error::Root);
    }
    Ok((canonical, repo))
}

fn validate_rel_path(rel: &str) -> Result<&Path, Error> {
    if rel.is_empty() || rel.chars().any(char::is_control) {
        return Err(Error::Invalid);
    }
    let path = Path::new(rel);
    if path.is_absolute() {
        return Err(Error::Invalid);
    }
    for comp in path.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(Error::Invalid);
        }
    }
    Ok(path)
}

fn validate_ref_label(name: &str) -> Result<(), Error> {
    if name.trim().is_empty()
        || name.len() > 128
        || name.starts_with('-')
        || name.contains("..")
        || name.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

/// Inspect status, changed files, local branches and up to `commit_limit` recent
/// commits (at most 200) of one explicit, trusted local worktree.
///
/// Ancestors are not searched. Global configuration is ignored, while
/// repository-local configuration and attributes still apply. Nothing is written.
pub fn inspect(root: &Path, commit_limit: usize) -> Result<Snapshot, Error> {
    let (_, repo) = open_trusted(root)?;
    let head = repo.head().map_err(|_| Error::Head)?;
    let current_branch = head.referent_name().map(|name| name.shorten().to_string());
    let head_id = head.id().map(|id| id.to_string());

    let mut status = Status {
        branch: current_branch.clone(),
        head: head_id,
        staged: 0,
        worktree: 0,
    };

    let mut map: BTreeMap<String, FileEntry> = BTreeMap::new();
    let changes = repo
        .status(gix::progress::Discard)
        .map_err(|_| Error::Status)?
        .untracked_files(gix::status::UntrackedFiles::Files)
        .into_iter([])
        .map_err(|_| Error::Status)?;

    for change in changes {
        match change.map_err(|_| Error::Status)? {
            gix::status::Item::TreeIndex(item) => {
                status.staged += 1;
                let (path, kind) = match &item {
                    gix::diff::index::Change::Addition { location, .. } => {
                        (location.to_string(), ChangeKind::Added)
                    }
                    gix::diff::index::Change::Deletion { location, .. } => {
                        (location.to_string(), ChangeKind::Deleted)
                    }
                    gix::diff::index::Change::Modification { location, .. } => {
                        (location.to_string(), ChangeKind::Modified)
                    }
                    gix::diff::index::Change::Rewrite { location, .. } => {
                        (location.to_string(), ChangeKind::Renamed)
                    }
                };
                let entry = map.entry(path.clone()).or_insert(FileEntry {
                    path,
                    staged: None,
                    worktree: None,
                });
                entry.staged = Some(kind);
            }
            gix::status::Item::IndexWorktree(item) => {
                status.worktree += 1;
                let (path, kind) = match &item {
                    gix::status::index_worktree::Item::Modification {
                        rela_path, status, ..
                    } => {
                        let k = match status {
                            gix::status::plumbing::index_as_worktree::EntryStatus::Change(
                                gix::status::plumbing::index_as_worktree::Change::Removed,
                            ) => ChangeKind::Deleted,
                            _ => ChangeKind::Modified,
                        };
                        (rela_path.to_string(), k)
                    }
                    gix::status::index_worktree::Item::DirectoryContents { entry, .. } => {
                        (entry.rela_path.to_string(), ChangeKind::Untracked)
                    }
                    gix::status::index_worktree::Item::Rewrite { dirwalk_entry, .. } => {
                        (dirwalk_entry.rela_path.to_string(), ChangeKind::Renamed)
                    }
                };
                let entry = map.entry(path.clone()).or_insert(FileEntry {
                    path,
                    staged: None,
                    worktree: None,
                });
                entry.worktree = Some(kind);
            }
        }
    }

    let files: Vec<FileEntry> = map.into_values().collect();

    // Collect local branches via gix references.
    let mut branches = Vec::new();
    if let Ok(refs) = repo.references()
        && let Ok(local) = refs.local_branches()
    {
        for reference in local.flatten() {
            let name = reference.name().shorten().to_string();
            let current = current_branch.as_deref() == Some(name.as_str());
            let target = reference.try_id().map(|id| id.to_string());
            branches.push(BranchInfo {
                name,
                current,
                target,
            });
        }
    }
    branches.sort_by(|a, b| b.current.cmp(&a.current).then_with(|| a.name.cmp(&b.name)));

    // Walk recent commits from HEAD via gix rev_walk.
    let mut commits = Vec::new();
    if let Some(tip) = head.id()
        && let Ok(walk) = repo.rev_walk([tip.detach()]).all()
    {
        for info in walk.take(commit_limit.min(200)).flatten() {
            if let Ok(commit) = info.object() {
                let id = commit.id.to_string();
                let short_id = id.chars().take(7).collect();
                let summary = commit
                    .message()
                    .map(|m| m.title.to_string())
                    .unwrap_or_default();
                let (author, timestamp) = commit
                    .author()
                    .map(|sig| (sig.name.to_string(), sig.seconds()))
                    .unwrap_or_else(|_| (String::new(), 0));
                commits.push(CommitSummary {
                    id,
                    short_id,
                    summary,
                    author,
                    timestamp,
                });
            }
        }
    }

    Ok(Snapshot {
        status,
        files,
        branches,
        commits,
    })
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0) || std::str::from_utf8(bytes).is_err()
}

/// Compute a token-aware in-place [`FileDiff`] for `rel_path`.
///
/// A genuinely missing path is an absent side. Unsupported or failed reads return [`Error::Status`]
/// rather than displaying them as deletions.
pub fn diff_file(
    root: &Path,
    rel_path: &str,
    comparison: Comparison,
    context: usize,
) -> Result<FileDiff, Error> {
    let (canonical, repo) = open_trusted(root)?;
    let rel = validate_rel_path(rel_path)?;
    let (old_bytes, new_bytes, fp) = match comparison {
        Comparison::Staged => (
            read_head_blob(&repo, rel_path)?.unwrap_or_default(),
            read_index_blob(&repo, rel_path)?.unwrap_or_default(),
            None,
        ),
        Comparison::Worktree => {
            let base = read_index_blob(&repo, rel_path)?.unwrap_or_default();
            let disk = read_disk_file(&canonical, rel)?.unwrap_or_default();
            let fp = Some(Fingerprint::of(&disk));
            (base, disk, fp)
        }
    };

    if old_bytes.len() > MAX_DIFF_BYTES || new_bytes.len() > MAX_DIFF_BYTES {
        return Ok(FileDiff {
            path: rel_path.to_owned(),
            hunks: Vec::new(),
            additions: 0,
            deletions: 0,
            binary: true,
            worktree_fingerprint: fp,
            context,
        });
    }
    if is_binary(&old_bytes) || is_binary(&new_bytes) {
        return Ok(FileDiff {
            path: rel_path.to_owned(),
            hunks: Vec::new(),
            additions: 0,
            deletions: 0,
            binary: true,
            worktree_fingerprint: fp,
            context,
        });
    }
    let old_str = String::from_utf8(old_bytes).unwrap_or_default();
    let new_str = String::from_utf8(new_bytes).unwrap_or_default();
    let mut out = diff_text(rel_path, &old_str, &new_str, context);
    out.worktree_fingerprint = fp;
    Ok(out)
}

fn collect_tree_blobs(
    repo: &gix::Repository,
    tree_id: gix::ObjectId,
    prefix: &str,
    depth: usize,
    out: &mut BTreeMap<String, gix::ObjectId>,
) -> Result<(), Error> {
    if depth > 128 {
        return Err(Error::Status);
    }
    let obj = repo.find_object(tree_id).map_err(|_| Error::Status)?;
    let tree = obj.try_into_tree().map_err(|_| Error::Status)?;
    for entry in tree.iter() {
        let entry = entry.map_err(|_| Error::Status)?;
        let name = std::str::from_utf8(entry.filename().as_ref()).map_err(|_| Error::Status)?;
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        if entry.mode().is_tree() {
            collect_tree_blobs(repo, entry.object_id(), &path, depth + 1, out)?;
        } else if entry.mode().is_blob() {
            if out.len() >= 2000 {
                return Err(Error::Status);
            }
            out.insert(path, entry.object_id());
        }
    }
    Ok(())
}

/// Compute commit-to-commit in-place [`FileDiff`]s for `commit_id` against its
/// first parent (or the empty tree for a root commit). If either tree exceeds
/// the 2,000-file bound or cannot be read completely, return [`Error::Status`].
pub fn diff_commit(root: &Path, commit_id: &str, context: usize) -> Result<Vec<FileDiff>, Error> {
    let (_, repo) = open_trusted(root)?;
    let oid = gix::ObjectId::from_hex(commit_id.as_bytes()).map_err(|_| Error::Invalid)?;
    let commit = repo
        .find_object(oid)
        .map_err(|_| Error::Head)?
        .try_into_commit()
        .map_err(|_| Error::Head)?;
    let new_tree_id = commit.tree_id().map_err(|_| Error::Status)?.detach();
    let mut new_blobs = BTreeMap::new();
    collect_tree_blobs(&repo, new_tree_id, "", 0, &mut new_blobs)?;

    let mut old_blobs = BTreeMap::new();
    if let Some(parent_id) = commit.parent_ids().next() {
        let parent = repo
            .find_object(parent_id.detach())
            .map_err(|_| Error::Status)?
            .try_into_commit()
            .map_err(|_| Error::Status)?;
        let tree = parent.tree_id().map_err(|_| Error::Status)?.detach();
        collect_tree_blobs(&repo, tree, "", 0, &mut old_blobs)?;
    }

    let mut all_paths: BTreeMap<&str, (Option<gix::ObjectId>, Option<gix::ObjectId>)> =
        BTreeMap::new();
    for (p, id) in &old_blobs {
        all_paths.entry(p.as_str()).or_default().0 = Some(*id);
    }
    for (p, id) in &new_blobs {
        all_paths.entry(p.as_str()).or_default().1 = Some(*id);
    }

    let mut diffs = Vec::new();
    for (path, (old_id, new_id)) in all_paths {
        if old_id == new_id {
            continue;
        }
        let blob = |id: Option<gix::ObjectId>| -> Result<Vec<u8>, Error> {
            let Some(id) = id else {
                return Ok(Vec::new());
            };
            let object = repo.find_object(id).map_err(|_| Error::Status)?;
            if !object.kind.is_blob() {
                return Err(Error::Status);
            }
            Ok(object.data.clone())
        };
        let old_bytes = blob(old_id)?;
        let new_bytes = blob(new_id)?;
        if old_bytes.len() > MAX_DIFF_BYTES
            || new_bytes.len() > MAX_DIFF_BYTES
            || is_binary(&old_bytes)
            || is_binary(&new_bytes)
        {
            diffs.push(FileDiff {
                path: path.to_owned(),
                hunks: Vec::new(),
                additions: 0,
                deletions: 0,
                binary: true,
                worktree_fingerprint: None,
                context,
            });
            continue;
        }
        let old_str = String::from_utf8(old_bytes).unwrap_or_default();
        let new_str = String::from_utf8(new_bytes).unwrap_or_default();
        let fd = diff_text(path, &old_str, &new_str, context);
        if !fd.hunks.is_empty() {
            diffs.push(fd);
        }
    }
    Ok(diffs)
}

/// Stage a single hunk from `diff` into the Git index.
///
/// Rejects with [`Error::Stale`] without touching the index if the working-tree
/// file on disk changed since `diff` was computed.
pub fn stage_hunk(root: &Path, diff: &FileDiff, hunk_index: usize) -> Result<(), Error> {
    let (canonical, _) = open_trusted(root)?;
    let rel = validate_rel_path(&diff.path)?;
    let hunk = diff.hunks.get(hunk_index).ok_or(Error::Invalid)?;
    if let Some(expected) = diff.worktree_fingerprint {
        let current = read_disk_file(&canonical, rel)
            .map_err(|_| Error::Stale)?
            .unwrap_or_default();
        if Fingerprint::of(&current) != expected {
            return Err(Error::Stale);
        }
    }
    if diff.binary || diff.worktree_fingerprint.is_none() {
        return Err(Error::Invalid);
    }
    apply_index_patch(&canonical, &hunk.to_patch(&diff.path), false)
}

/// Unstage one reviewed hunk without touching the working tree. The current
/// staged diff must still equal the review.
pub fn unstage_hunk(root: &Path, diff: &FileDiff, hunk_index: usize) -> Result<(), Error> {
    let (canonical, _) = open_trusted(root)?;
    validate_rel_path(&diff.path)?;
    if diff.binary || diff.worktree_fingerprint.is_some() {
        return Err(Error::Invalid);
    }
    if diff_file(&canonical, &diff.path, Comparison::Staged, diff.context)? != *diff {
        return Err(Error::Stale);
    }
    let hunk = diff.hunks.get(hunk_index).ok_or(Error::Invalid)?;
    apply_index_patch(&canonical, &hunk.to_patch(&diff.path), true)
}

fn apply_index_patch(canonical: &Path, patch: &str, reverse: bool) -> Result<(), Error> {
    let mut command = workflow::command(canonical);
    command.args(["apply", "--cached", "--unidiff-zero"]);
    if reverse {
        command.arg("--reverse");
    }
    let mut child = command
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Error::Command)?;
    let Some(mut stdin) = child.stdin.take() else {
        return Err(Error::Command);
    };
    let wrote = stdin.write_all(patch.as_bytes());
    drop(stdin);
    let status = child.wait().map_err(|_| Error::Command)?;
    if status.success() && wrote.is_ok() {
        Ok(())
    } else {
        Err(Error::Command)
    }
}

fn run_git_write(root: &Path, args: &[&str]) -> Result<(), Error> {
    let (canonical, _) = open_trusted(root)?;
    let status = workflow::command(&canonical)
        .args(args)
        .status()
        .map_err(|_| Error::Command)?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::Command)
    }
}

/// Resolve a user-selected regular file within the trusted worktree for an
/// external editor. Symlink ancestors and symlink targets are refused.
pub fn editable_file(root: &Path, rel: &str) -> Result<PathBuf, Error> {
    let (mut path, _) = open_trusted(root)?;
    let mut components = validate_rel_path(rel)?.components().peekable();
    while let Some(part) = components.next() {
        path.push(part.as_os_str());
        let metadata = std::fs::symlink_metadata(&path).map_err(|_| Error::Invalid)?;
        if components.peek().is_some() {
            if !metadata.is_dir() {
                return Err(Error::Invalid);
            }
        } else if !metadata.is_file() {
            return Err(Error::Invalid);
        }
    }
    Ok(path)
}

/// Stage one repository-relative path into the index.
pub fn stage(root: &Path, rel_path: &str) -> Result<(), Error> {
    validate_rel_path(rel_path)?;
    run_git_write(root, &["add", "--", rel_path])
}

/// Unstage one repository-relative path from the index without touching disk.
pub fn unstage(root: &Path, rel_path: &str) -> Result<(), Error> {
    validate_rel_path(rel_path)?;
    // Works on both unborn HEAD and normal HEAD.
    let (_, repo) = open_trusted(root)?;
    if repo.head().ok().and_then(|h| h.id()).is_some() {
        run_git_write(root, &["reset", "-q", "HEAD", "--", rel_path])
    } else {
        run_git_write(root, &["rm", "--cached", "-q", "--", rel_path])
    }
}

/// Stage all tracked and untracked changes in the worktree.
pub fn stage_all(root: &Path) -> Result<(), Error> {
    run_git_write(root, &["add", "-A"])
}

/// Unstage all staged changes without modifying the working tree.
pub fn unstage_all(root: &Path) -> Result<(), Error> {
    let (_, repo) = open_trusted(root)?;
    if repo.head().ok().and_then(|h| h.id()).is_some() {
        run_git_write(root, &["reset", "-q", "HEAD"])
    } else {
        run_git_write(root, &["rm", "--cached", "-r", "-q", "."])
    }
}

/// Discard unstaged working-tree modifications for one tracked path.
pub fn discard(root: &Path, rel_path: &str) -> Result<(), Error> {
    validate_rel_path(rel_path)?;
    run_git_write(root, &["checkout", "--", rel_path])
}

/// Create a commit from currently staged changes with an explicit non-empty message.
pub fn commit(root: &Path, message: &str) -> Result<(), Error> {
    let trimmed = message.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 {
        return Err(Error::Invalid);
    }
    run_git_write(root, &["commit", "-q", "-m", trimmed])
}

/// Switch to an existing local branch.
pub fn switch_branch(root: &Path, branch: &str) -> Result<(), Error> {
    validate_ref_label(branch)?;
    run_git_write(root, &["checkout", "-q", branch])
}

/// Create and switch to a new local branch at HEAD.
pub fn create_branch(root: &Path, branch: &str) -> Result<(), Error> {
    validate_ref_label(branch)?;
    run_git_write(root, &["checkout", "-q", "-b", branch])
}
