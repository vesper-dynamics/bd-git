//! Local Git inspection for Baby Dragon applications.
#![deny(missing_docs)]
use std::path::Path;

/// One read of a trusted worktree. Counts refer to status entries and can overlap.
#[derive(Debug, PartialEq, Eq)]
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

/// Inspection failure. A failed query never produces a clean status.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Could not open the supplied repository.
    Open,
    /// Bare repository or a path other than the worktree root.
    Root,
    /// HEAD could not be read.
    Head,
    /// Incomplete comparison.
    Status,
}

/// Inspect one explicit, trusted local worktree without discovering ancestors.
/// Uses isolated gix configuration. Repository-local config and attributes still apply.
pub fn inspect(root: &Path) -> Result<Status, Error> {
    let root = root.canonicalize().map_err(|_| Error::Open)?;
    let options = gix::open::Options::isolated().bail_if_untrusted(true);
    let repo = gix::open_opts(&root, options).map_err(|_| Error::Open)?;
    let worktree = repo.workdir().ok_or(Error::Root)?;
    if worktree.canonicalize().map_err(|_| Error::Root)? != root {
        return Err(Error::Root);
    }

    let head = repo.head().map_err(|_| Error::Head)?;
    let mut result = Status {
        branch: head.referent_name().map(|name| name.shorten().to_string()),
        head: head.id().map(|id| id.to_string()),
        staged: 0,
        worktree: 0,
    };

    let changes = repo
        .status(gix::progress::Discard)
        .map_err(|_| Error::Status)?
        .untracked_files(gix::status::UntrackedFiles::Files)
        .into_iter([])
        .map_err(|_| Error::Status)?;
    for change in changes {
        match change.map_err(|_| Error::Status)? {
            gix::status::Item::TreeIndex(_) => result.staged += 1,
            gix::status::Item::IndexWorktree(_) => result.worktree += 1,
        }
    }
    Ok(result)
}
