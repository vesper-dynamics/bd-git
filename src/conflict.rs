//! The versions behind a conflicted file, and when it counts as resolved.
use crate::{
    ChangeKind, Error, FileDiff, RepoPath, diff_text,
    process::{fields, read, read_bounded},
    repository::open_trusted,
};
use std::{ffi::OsStr, fs, path::Path};

const LIMIT: usize = 4 * 1024 * 1024;

/// Every version Git knows of one conflicted file. A missing side was deleted
/// there, or never existed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// The conflicted path.
    pub path: RepoPath,
    /// The version both sides started from.
    pub base: Option<Vec<u8>>,
    /// Index stage 2. During a rebase this is the branch being rebased onto.
    pub ours: Option<Vec<u8>>,
    /// Index stage 3. During a rebase this is your own commit.
    pub theirs: Option<Vec<u8>>,
    /// The regular file on disk, as it is now.
    pub current: Option<Vec<u8>>,
    marker_size: usize,
}

impl Conflict {
    /// The current file as text, if it can be edited as text.
    pub fn text(&self) -> Option<&str> {
        let text = std::str::from_utf8(self.current.as_ref()?).ok()?;
        (!text.contains('\0')).then_some(text)
    }

    /// What each side changed, and how the file on disk differs from “ours”.
    /// A side that is binary or not UTF-8 has no lines to show.
    pub fn comparisons(&self, context: usize) -> [(&'static str, FileDiff); 3] {
        let compare = |old: &Option<Vec<u8>>, new: &Option<Vec<u8>>| {
            let (old, new) = (old.as_deref(), new.as_deref());
            between(&self.path, old, new, context)
        };
        [
            ("Changed by “ours”", compare(&self.base, &self.ours)),
            ("Changed by “theirs”", compare(&self.base, &self.theirs)),
            (
                "File on disk against “ours”",
                compare(&self.ours, &self.current),
            ),
        ]
    }

    /// Whether the file on disk still contains conflict markers.
    pub fn has_markers(&self) -> bool {
        self.current
            .as_deref()
            .is_some_and(|bytes| has_markers(bytes, self.marker_size))
    }
}

fn marker_size(root: &Path, path: &RepoPath) -> Result<usize, Error> {
    let args = ["check-attr", "-z", "conflict-marker-size", "--"].map(OsStr::new);
    let result = read(root, &[&args[..], &[path.as_os_str()]].concat())?;
    let value = fields(&result).nth(2).ok_or(Error::Status)?;
    Ok(match value {
        b"unspecified" | b"set" | b"unset" => 7,
        _ => std::str::from_utf8(value)
            .ok()
            .and_then(|v| v.parse::<i32>().ok())
            .map(|n| if n > 0 { n as usize } else { 7 })
            .ok_or_else(|| Error::refused("Cannot determine the conflict marker size."))?,
    })
}

fn has_markers(bytes: &[u8], size: usize) -> bool {
    bytes.split(|&b| b == b'\n').any(|line| {
        matches!(line.first(), Some(b'<' | b'>'))
            && line.len() >= size
            && line[..size].iter().all(|b| *b == line[0])
            && matches!(line.get(size), None | Some(b' ' | b'\r'))
    })
}

/// Read all versions of a conflicted file.
pub fn conflict(root: &Path, path: &RepoPath) -> Result<Conflict, Error> {
    let (root, _) = open_trusted(root)?;
    load(&root, path)
}

fn load(root: &Path, path: &RepoPath) -> Result<Conflict, Error> {
    let args = ["ls-files", "--unmerged", "-z", "--"].map(OsStr::new);
    let listed = read(root, &[&args[..], &[path.as_os_str()]].concat())?;
    let mut sides = [None, None, None];
    let mut found = false;
    for field in fields(&listed) {
        let tab = field
            .iter()
            .position(|&b| b == b'\t')
            .ok_or(Error::Status)?;
        if &field[tab + 1..] != path.as_bytes() {
            continue;
        }
        let head = String::from_utf8_lossy(&field[..tab]).into_owned();
        let [_, id, stage] = head.split(' ').collect::<Vec<_>>()[..] else {
            return Err(Error::Status);
        };
        let slot = stage
            .parse::<usize>()
            .ok()
            .and_then(|n| sides.get_mut(n.wrapping_sub(1)));
        *slot.ok_or(Error::Status)? = Some(
            read_bounded(root, &["cat-file", "blob", id], LIMIT, &[0])?
                .ok_or_else(|| Error::refused("This file is too large to compare."))?,
        );
        found = true;
    }
    if !found {
        return Err(Error::Stale);
    }
    let on_disk = root.join(path);
    let current = match fs::symlink_metadata(&on_disk) {
        Ok(metadata) if metadata.is_file() && metadata.len() <= LIMIT as u64 => {
            Some(fs::read(&on_disk).map_err(|_| Error::Status)?)
        }
        Ok(metadata) if metadata.is_file() => {
            return Err(Error::refused("This file is too large to compare."));
        }
        _ => None,
    };
    let [base, ours, theirs] = sides;
    Ok(Conflict {
        marker_size: marker_size(root, path)?,
        path: path.clone(),
        base,
        ours,
        theirs,
        current,
    })
}

pub(crate) fn require_resolved(root: &Path, path: &RepoPath) -> Result<(), Error> {
    let on_disk = root.join(path);
    let plain = fs::symlink_metadata(&on_disk).is_ok_and(|metadata| metadata.is_file());
    if plain
        && has_markers(
            &fs::read(&on_disk).map_err(|_| Error::Status)?,
            marker_size(root, path)?,
        )
    {
        return Err(Error::refused(format!(
            "{path} still contains conflict markers. Edit it, or choose “Mark resolved as it is”."
        )));
    }
    Ok(())
}

/// Your side against the file on disk, for display only.
pub(crate) fn review(root: &Path, path: &RepoPath, context: usize) -> Result<FileDiff, Error> {
    let conflict = load(root, path)?;
    Ok(between(
        path,
        conflict.ours.as_deref(),
        conflict.current.as_deref(),
        context,
    ))
}

fn between(path: &RepoPath, old: Option<&[u8]>, new: Option<&[u8]>, context: usize) -> FileDiff {
    let text = |side: Option<&[u8]>| {
        let text = std::str::from_utf8(side.unwrap_or_default()).ok()?;
        (!text.contains('\0')).then(|| text.to_owned())
    };
    let mut diff = match (text(old), text(new)) {
        (Some(old), Some(new)) => diff_text(path.clone(), &old, &new, context),
        _ => FileDiff {
            binary: true,
            ..diff_text(path.clone(), "", "", context)
        },
    };
    diff.change = Some(match (old, new) {
        (Some(_), None) => ChangeKind::Deleted,
        (None, Some(_)) => ChangeKind::Added,
        _ => ChangeKind::Conflicted,
    });
    diff
}

#[cfg(test)]
mod tests {
    fn has_markers(bytes: &[u8]) -> bool {
        super::has_markers(bytes, 7)
    }

    #[test]
    fn markers_are_recognised_only_as_git_writes_them() {
        assert!(has_markers(b"a\n<<<<<<< HEAD\r\n"));
        assert!(has_markers(b">>>>>>> topic"));
        assert!(!has_markers(b"a <<<<<<< b\n=======\n<<<<<<<<<<\n"));
    }
}
