//! Finding, opening and naming things in a trusted worktree.
use crate::{Error, RepoPath, process::read};
use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// Open `root` itself, never a parent, and return its canonical path.
pub(crate) fn open_trusted(root: &Path) -> Result<(PathBuf, gix::Repository), Error> {
    let canonical = root.canonicalize().map_err(|_| Error::Open)?;
    let options = gix::open::Options::isolated().bail_if_untrusted(true);
    let repo = gix::open_opts(&canonical, options).map_err(|_| Error::Open)?;
    let worktree = repo.workdir().ok_or(Error::Root)?;
    if worktree.canonicalize().map_err(|_| Error::Root)? != canonical {
        return Err(Error::Root);
    }
    if repo
        .config_snapshot()
        .string("extensions.refstorage")
        .is_some_and(|format| !format.eq_ignore_ascii_case(b"files"))
    {
        return Err(Error::Unsupported("reference storage other than files"));
    }
    Ok((canonical, repo))
}

/// Find the root of the worktree that contains `path`, which may be a file or
/// directory anywhere inside it. A bare repository has no worktree.
pub fn discover(path: &Path) -> Result<PathBuf, Error> {
    let path = path.canonicalize().map_err(|_| Error::Open)?;
    let directory = if path.is_dir() {
        path.as_path()
    } else {
        path.parent().ok_or(Error::Open)?
    };
    let bytes =
        read(directory, &["rev-parse", "--show-toplevel"]).map_err(|error| match error {
            Error::Command(text) if text.contains("work tree") => Error::Root,
            Error::Command(text) if text.contains("dubious ownership") => {
                Error::refused("This repository belongs to another user, so it is not trusted.")
            }
            _ => Error::Open,
        })?;
    let root = PathBuf::from(OsStr::from_bytes(
        bytes.strip_suffix(b"\n").unwrap_or(&bytes),
    ));
    open_trusted(&root).map(|(root, _)| root)
}

/// Resolve a user-selected regular file within the trusted worktree for an
/// external editor. Symlink ancestors and symlink targets are refused.
pub fn editable_file(root: &Path, rel: &RepoPath) -> Result<PathBuf, Error> {
    let (mut path, _) = open_trusted(root)?;
    let mut components = rel.as_path().components().peekable();
    while let Some(part) = components.next() {
        path.push(part.as_os_str());
        let metadata = std::fs::symlink_metadata(&path).map_err(|_| Error::Invalid)?;
        let expected = if components.peek().is_some() {
            metadata.is_dir()
        } else {
            metadata.is_file()
        };
        if !expected {
            return Err(Error::Invalid);
        }
    }
    Ok(path)
}

/// Resolve an untracked entry, so a caller can move it to the Trash. Anything
/// Git knows about, and anything behind a symlink, is refused.
pub fn untracked_file(root: &Path, rel: &RepoPath) -> Result<PathBuf, Error> {
    let (root, _) = open_trusted(root)?;
    let listed = crate::status::entries(&root, Some(rel))?;
    let wanted = rel.as_bytes().strip_suffix(b"/").unwrap_or(rel.as_bytes());
    let known = listed.iter().any(|entry| {
        let path = entry.path.as_bytes();
        entry.worktree == Some(crate::ChangeKind::Untracked)
            && entry.staged.is_none()
            && path.strip_suffix(b"/").unwrap_or(path) == wanted
    });
    if !known {
        return Err(Error::Stale);
    }
    Ok(root.join(OsStr::from_bytes(wanted)))
}

pub(crate) fn valid_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Resolve a reference, or an exact ID, to a commit ID.
pub(crate) fn commit_id(root: &Path, reference: &str) -> Result<String, Error> {
    let spec = format!("{reference}^{{commit}}");
    let id = crate::process::one(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &spec,
        ],
    )
    .map_err(|_| Error::Invalid)?;
    if valid_id(&id) {
        Ok(id)
    } else {
        Err(Error::Invalid)
    }
}

/// Require a full commit ID, not a name that could move.
pub(crate) fn exact_commit(root: &Path, id: &str) -> Result<(), Error> {
    if valid_id(id) && commit_id(root, id)? == id {
        Ok(())
    } else {
        Err(Error::Invalid)
    }
}

/// The first seven characters of an object ID.
pub(crate) fn short(id: &str) -> &str {
    id.get(..7).unwrap_or(id)
}
