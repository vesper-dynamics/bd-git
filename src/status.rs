//! Changed files, conflicts and branches of one worktree.
//!
//! Git itself computes the status, so ignore rules, line endings, filters and
//! renames are exactly those its own operations will use.
use crate::{
    Branch, CommitSummary, Error, HistoryOptions, RepoPath, history,
    process::{fields, read},
    refs,
    repository::open_trusted,
};
use std::{collections::BTreeSet, ffi::OsStr, path::Path};

/// One read of a trusted worktree. Counts refer to status entries and can overlap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Short display name or None for detached HEAD.
    pub branch: Option<String>,
    /// Full object ID or None for an unborn branch.
    pub head: Option<String>,
    /// Changes from HEAD to the index.
    pub staged: usize,
    /// Changes from the index to disk, including untracked files and conflicts.
    pub worktree: usize,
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
    /// A file became a link, or the other way round.
    TypeChanged,
    /// Untracked file on disk.
    Untracked,
    /// Both sides of an integration changed the file.
    Conflicted,
}

impl ChangeKind {
    /// Single-character status code (`A`, `M`, `D`, `R`, `T`, `?`, `!`).
    pub const fn code(self) -> char {
        match self {
            Self::Added => 'A',
            Self::Modified => 'M',
            Self::Deleted => 'D',
            Self::Renamed => 'R',
            Self::TypeChanged => 'T',
            Self::Untracked => '?',
            Self::Conflicted => '!',
        }
    }

    pub(crate) fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            b'A' => Self::Added,
            b'M' => Self::Modified,
            b'D' => Self::Deleted,
            b'R' | b'C' => Self::Renamed,
            b'T' => Self::TypeChanged,
            _ => return None,
        })
    }
}

/// One changed path in a repository snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// Repository-relative path. An untracked nested repository ends in `/`.
    pub path: RepoPath,
    /// Where a renamed or copied file came from.
    pub original: Option<RepoPath>,
    /// Staged change (HEAD -> index), if any.
    pub staged: Option<ChangeKind>,
    /// Unstaged working-tree change (index -> disk), if any.
    pub worktree: Option<ChangeKind>,
}

impl FileEntry {
    /// Whether the index still holds several versions of this file.
    pub fn is_conflicted(&self) -> bool {
        self.worktree == Some(ChangeKind::Conflicted)
    }

    /// Whether Git does not track this file at all.
    pub fn is_untracked(&self) -> bool {
        self.worktree == Some(ChangeKind::Untracked) && self.staged.is_none()
    }
}

/// The branch, parent and staged entries displayed when a commit draft starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitBase {
    pub(crate) branch: Option<String>,
    pub(crate) head: Option<String>,
    pub(crate) entries: u64,
}

/// Full read-only snapshot of a trusted local Git worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// Bind commit and amend requests to the staged state being shown.
    pub commit_base: CommitBase,
    /// Summary counts and HEAD/branch identity.
    pub status: Status,
    /// Sorted list of staged, unstaged, and untracked files.
    pub files: Vec<FileEntry>,
    /// Local branches sorted with the active branch first.
    pub branches: Vec<Branch>,
    /// Most recent commits reachable from HEAD.
    pub commits: Vec<CommitSummary>,
}

impl Snapshot {
    /// The entry for an exact path.
    pub fn get(&self, path: &RepoPath) -> Option<&FileEntry> {
        self.files.iter().find(|entry| entry.path == *path)
    }
}

/// Inspect status, changed files, local branches and up to `commit_limit`
/// recent commits of one explicit, trusted local worktree. Nothing is written
/// and ancestors are not searched; see [`discover`](crate::discover).
pub fn inspect(root: &Path, commit_limit: usize) -> Result<Snapshot, Error> {
    let (root, repo) = open_trusted(root)?;
    let head = repo.head().map_err(|_| Error::Head)?;
    let branch = head.referent_name().map(|name| name.shorten().to_string());
    let id = head.id().map(|id| id.to_string());
    let index = crate::process::fingerprint(&root, &["ls-files", "--stage", "-z"])?;
    let files = entries(&root, None)?;
    let commits = if commit_limit == 0 || id.is_none() {
        Vec::new()
    } else {
        history(&root, &HistoryOptions::new(commit_limit))?
    };
    let branches = refs::branches(&root)?;
    let current = repo.head().map_err(|_| Error::Head)?;
    if current.referent_name().map(|n| n.shorten().to_string()) != branch
        || current.id().map(|id| id.to_string()) != id
        || crate::process::fingerprint(&root, &["ls-files", "--stage", "-z"])? != index
    {
        return Err(Error::Stale);
    }
    Ok(Snapshot {
        commit_base: CommitBase {
            branch: branch.clone(),
            head: id.clone(),
            entries: index,
        },
        status: Status {
            branch,
            head: id,
            staged: files.iter().filter(|f| f.staged.is_some()).count(),
            worktree: files.iter().filter(|f| f.worktree.is_some()).count(),
        },
        files,
        branches,
        commits,
    })
}

/// Parse `git status --porcelain=v2 -z`, optionally for one exact path.
pub(crate) fn entries(root: &Path, only: Option<&RepoPath>) -> Result<Vec<FileEntry>, Error> {
    let mut args: Vec<&OsStr> = [
        "status",
        "--porcelain=v2",
        "-z",
        "--untracked-files=all",
        "--renames",
    ]
    .map(OsStr::new)
    .to_vec();
    if let Some(path) = only {
        args.extend([OsStr::new("--"), path.as_os_str()]);
    }
    let bytes = read(root, &args).map_err(|_| Error::Status)?;
    let mut fields = fields(&bytes);
    let mut files = Vec::new();
    while let Some(field) = fields.next() {
        // The path follows a fixed number of space-separated columns.
        let path = |columns: usize| {
            let bytes = field.splitn(columns + 1, |&b| b == b' ').nth(columns);
            bytes.ok_or(Error::Status).and_then(path)
        };
        let change = |at: usize| ChangeKind::from_code(field.get(at).copied().unwrap_or(b'.'));
        let mut original = None;
        let (path, staged, worktree) = match field.first() {
            Some(b'1') => (path(8)?, change(2), change(3)),
            Some(b'2') => {
                let path = path(9)?;
                original = Some(self::path(fields.next().ok_or(Error::Status)?)?);
                (path, change(2), change(3))
            }
            Some(b'u') => (path(10)?, None, Some(ChangeKind::Conflicted)),
            Some(b'?') => (path(1)?, None, Some(ChangeKind::Untracked)),
            _ => return Err(Error::Status),
        };
        files.push(FileEntry {
            path,
            original,
            staged,
            worktree,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    // A file whose deletion is staged but that is still on disk is listed twice.
    files.dedup_by(|second, first| {
        let same = second.path == first.path;
        if same {
            first.staged = first.staged.or(second.staged);
            first.worktree = first.worktree.or(second.worktree);
            first.original = first.original.take().or(second.original.take());
        }
        same
    });
    Ok(files)
}

fn path(bytes: &[u8]) -> Result<RepoPath, Error> {
    RepoPath::new(bytes).map_err(|_| Error::Status)
}

/// Files on disk that Git does not track and that `incoming` would replace.
///
/// Git itself protects ordinary untracked files, but silently overwrites ones
/// it was told to ignore. Those can hold work too.
pub(crate) fn overwritten(
    root: &Path,
    incoming: &BTreeSet<RepoPath>,
) -> Result<Vec<RepoPath>, Error> {
    let mut found = Vec::new();
    for path in incoming {
        // The first existing thing on the way that is not a plain directory.
        let mut at = root.to_owned();
        let mut depth = Vec::new();
        for part in path.as_path().components() {
            at.push(part.as_os_str());
            depth.push(part.as_os_str());
            let metadata = match std::fs::symlink_metadata(&at) {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(_) => return Err(Error::Status),
            };
            let full = depth.len() == path.as_path().components().count();
            if metadata.is_dir() && !full {
                continue;
            }
            let existing: std::path::PathBuf = depth.iter().collect();
            let existing = RepoPath::try_from(existing.as_path())?;
            let args = ["ls-files", "--others", "-z", "--"].map(OsStr::new);
            let listed = read(root, &[&args[..], &[existing.as_os_str()]].concat())?;
            if let Some(first) = fields(&listed).next() {
                found.push(self::path(first)?);
            }
            break;
        }
    }
    found.sort();
    found.dedup();
    Ok(found)
}
