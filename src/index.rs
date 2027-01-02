//! Staging and unstaging whole files.
use crate::{
    ChangeKind, Error, FileEntry, RepoPath, conflict, process,
    recovery::{self, Scope},
    repository::open_trusted,
    status::entries,
};
use std::path::Path;

/// Feed exact paths to Git, so none is read as an option or pattern.
fn with_paths(root: &Path, args: &[&str], paths: &[&RepoPath]) -> Result<(), Error> {
    let mut args = args.to_vec();
    args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    process::write(root, &args, &input, None).map(drop)
}

pub(crate) fn add(root: &Path, paths: &[&RepoPath]) -> Result<(), Error> {
    with_paths(root, &["add", "--all"], paths)
}

/// Git lists an untracked nested repository as a directory. Adding it would
/// record only a link to its current commit, not its files.
fn is_repository(entry: &FileEntry) -> bool {
    entry.is_untracked() && entry.path.as_bytes().ends_with(b"/")
}

fn find(root: &Path, path: &RepoPath) -> Result<FileEntry, Error> {
    entries(root, None)?
        .into_iter()
        .find(|entry| entry.path == *path)
        .ok_or(Error::Stale)
}

/// Stage one file, including its deletion. A conflicted file is refused while
/// it still contains conflict markers.
pub fn stage(root: &Path, path: &RepoPath) -> Result<(), Error> {
    let (root, _) = open_trusted(root)?;
    let entry = find(&root, path)?;
    if is_repository(&entry) {
        return Err(Error::refused(format!(
            "{path} is a separate repository, so its files cannot be staged here."
        )));
    }
    if entry.is_conflicted() {
        conflict::require_resolved(&root, path)?;
    }
    if entry.worktree == Some(ChangeKind::Deleted) && entry.staged.is_some() {
        // The staged version is the only copy left.
        keep_staged(&root, path)?;
    }
    add(&root, &[path])
}

/// Stage every tracked and untracked change except nested repositories. Refused while any conflicted
/// file still contains conflict markers.
pub fn stage_all(root: &Path) -> Result<(), Error> {
    let (root, _) = open_trusted(root)?;
    let files: Vec<FileEntry> = entries(&root, None)?
        .into_iter()
        .filter(|entry| entry.worktree.is_some() && !is_repository(entry))
        .collect();
    for entry in files.iter().filter(|entry| entry.is_conflicted()) {
        conflict::require_resolved(&root, &entry.path)?;
    }
    let kept: Vec<RepoPath> = files
        .iter()
        .filter(|entry| entry.worktree == Some(ChangeKind::Deleted) && entry.staged.is_some())
        .map(|entry| entry.path.clone())
        .collect();
    if !kept.is_empty() {
        recovery::save(
            &root,
            "Staged versions of deleted files",
            Scope::Staged(&kept),
        )?;
    }
    if files.is_empty() {
        return Ok(());
    }
    add(
        &root,
        &files.iter().map(|entry| &entry.path).collect::<Vec<_>>(),
    )
}

/// Whether the staged version may exist nowhere else.
fn only_staged(entry: &FileEntry) -> bool {
    entry
        .staged
        .is_some_and(|change| change != ChangeKind::Deleted)
        && entry.worktree.is_some()
        && !entry.is_conflicted()
}

/// Keep a copy of a staged version that differs from both HEAD and the disk.
pub(crate) fn keep_staged(root: &Path, path: &RepoPath) -> Result<(), Error> {
    let entry = find(root, path)?;
    if only_staged(&entry) {
        let paths = [path.clone()];
        recovery::save(
            root,
            &format!("Staged version of {path}"),
            Scope::Staged(&paths),
        )?;
    }
    Ok(())
}

/// Unstage one file, both names of a renamed one, without touching the disk.
/// A staged version that exists nowhere else is kept as a
/// [`Recovery`](crate::workflow::Recovery).
pub fn unstage(root: &Path, path: &RepoPath) -> Result<(), Error> {
    let (root, repo) = open_trusted(root)?;
    let entry = find(&root, path)?;
    if entry.is_conflicted() {
        return Err(Error::refused(
            "Resolve this conflict before unstaging the file.",
        ));
    }
    keep_staged(&root, path)?;
    let mut paths = vec![path];
    paths.extend(&entry.original);
    reset(&root, &repo, &paths)
}

/// Unstage everything without touching the disk.
pub fn unstage_all(root: &Path) -> Result<(), Error> {
    let (root, repo) = open_trusted(root)?;
    let files = entries(&root, None)?;
    if files.iter().any(FileEntry::is_conflicted) {
        return Err(Error::refused(
            "Resolve the conflicts before unstaging everything.",
        ));
    }
    let kept: Vec<RepoPath> = files
        .iter()
        .filter(|entry| only_staged(entry))
        .map(|entry| entry.path.clone())
        .collect();
    if !kept.is_empty() {
        recovery::save(&root, "Staged versions", Scope::Staged(&kept))?;
    }
    let paths: Vec<&RepoPath> = files
        .iter()
        .filter(|entry| entry.staged.is_some())
        .flat_map(|entry| std::iter::once(&entry.path).chain(&entry.original))
        .collect();
    if paths.is_empty() {
        return Ok(());
    }
    reset(&root, &repo, &paths)
}

fn reset(root: &Path, repo: &gix::Repository, paths: &[&RepoPath]) -> Result<(), Error> {
    if repo.head().map_err(|_| Error::Head)?.id().is_some() {
        with_paths(root, &["reset", "--quiet"], paths)
    } else {
        with_paths(root, &["rm", "--cached", "--quiet", "--force"], paths)
    }
}
