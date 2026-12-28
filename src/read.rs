//! Complete bounded per-file reads; distinguish absent sides from failed comparisons.
use super::{Error, MAX_DIFF_BYTES};
use std::{fs, io::Read, os::unix::fs::MetadataExt, path::Path};

pub(super) fn read_head_blob(
    repo: &gix::Repository,
    rel_path: &str,
) -> Result<Option<Vec<u8>>, Error> {
    let head = repo.head().map_err(|_| Error::Head)?;
    let Some(id) = head.id() else {
        return Ok(None);
    };
    let commit = id
        .object()
        .map_err(|_| Error::Head)?
        .try_into_commit()
        .map_err(|_| Error::Head)?;
    let tree = commit.tree().map_err(|_| Error::Status)?;
    let Some(entry) = tree
        .lookup_entry_by_path(rel_path)
        .map_err(|_| Error::Status)?
    else {
        return Ok(None);
    };
    if !entry.mode().is_blob() {
        return Err(Error::Status);
    }
    let obj = entry.object().map_err(|_| Error::Status)?;
    if !obj.kind.is_blob() {
        return Err(Error::Status);
    }
    Ok(Some(obj.data.clone()))
}

pub(super) fn read_index_blob(
    repo: &gix::Repository,
    rel_path: &str,
) -> Result<Option<Vec<u8>>, Error> {
    let index = repo.index_or_empty().map_err(|_| Error::Status)?;
    if index.entry_index_by_path(rel_path.into()).is_err() {
        return Ok(None);
    }
    let entry = index
        .entry_by_path_and_stage(rel_path.into(), gix::index::entry::Stage::Unconflicted)
        .ok_or(Error::Status)?;
    if !matches!(
        entry.mode,
        gix::index::entry::Mode::FILE | gix::index::entry::Mode::FILE_EXECUTABLE
    ) {
        return Err(Error::Status);
    }
    let obj = repo.find_object(entry.id).map_err(|_| Error::Status)?;
    if !obj.kind.is_blob() {
        return Err(Error::Status);
    }
    Ok(Some(obj.data.clone()))
}

pub(super) fn read_disk_file(root: &Path, rel: &Path) -> Result<Option<Vec<u8>>, Error> {
    // Trust the explicit worktree, not symlinked subdirectories. Missing paths
    // really are absent; unreadable, linked, or oversized paths are not empty.
    let mut path = root.to_owned();
    let mut components = rel.components().peekable();
    while let Some(part) = components.next() {
        path.push(part.as_os_str());
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Error::Status),
        };
        if components.peek().is_some() {
            if !meta.is_dir() {
                return Err(Error::Status);
            }
            continue;
        }
        if !meta.is_file() || meta.len() > MAX_DIFF_BYTES as u64 {
            return Err(Error::Status);
        }
        // Compare the open file and the observed path, and cap the actual
        // read independently of metadata. This isn't a hostile-race sandbox.
        let file = fs::File::open(&path).map_err(|_| Error::Status)?;
        let before = file.metadata().map_err(|_| Error::Status)?;
        if !before.is_file() || stamp(&before) != stamp(&meta) {
            return Err(Error::Status);
        }
        let mut bytes = Vec::new();
        (&file)
            .take(MAX_DIFF_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Status)?;
        let after = file.metadata().map_err(|_| Error::Status)?;
        let current = fs::symlink_metadata(&path).map_err(|_| Error::Status)?;
        if bytes.len() > MAX_DIFF_BYTES
            || stamp(&after) != stamp(&before)
            || stamp(&current) != stamp(&before)
            || !current.is_file()
        {
            return Err(Error::Status);
        }
        return Ok(Some(bytes));
    }
    Err(Error::Invalid)
}

fn stamp(m: &fs::Metadata) -> (u64, u64, u64, u32, i64, i64, i64, i64) {
    (
        m.dev(),
        m.ino(),
        m.len(),
        m.mode(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    )
}
