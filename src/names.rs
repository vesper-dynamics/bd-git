//! The checked out branch and the names of references, for a prompt or completion.
//!
//! Each call reads a few small files and runs no program, so it is quick enough
//! for every prompt. Anything unreadable, unusual or too large is left out: an
//! action must use [`inspect`](crate::inspect) instead. Repositories that keep
//! their references in another format than files show none.
use rustix::fs::{Mode, OFlags, open};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

/// Most names returned.
const NAMES: usize = 256;
/// Most folder entries looked at.
const ENTRIES: usize = 1024;
/// Folders above the starting one that may hold the repository.
const PARENTS: usize = 32;
/// Longest line of Git's own files.
const LINE: u64 = 4096;

/// What a name refers to.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ReferenceKind {
    /// A branch of this repository.
    Branch,
    /// A tag.
    Tag,
    /// The last known state of a remote's branch.
    Remote,
}

impl ReferenceKind {
    const ALL: [Self; 3] = [Self::Branch, Self::Tag, Self::Remote];

    fn folder(self) -> &'static str {
        match self {
            Self::Branch => "refs/heads/",
            Self::Tag => "refs/tags/",
            Self::Remote => "refs/remotes/",
        }
    }
}

/// A branch, tag or remote branch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reference {
    /// Its short name, such as `main` or `origin/main`.
    pub name: String,
    /// What it refers to.
    pub kind: ReferenceKind,
}

/// What is checked out in the worktree around `folder`: the branch's name, or
/// `@` and the start of the commit's id. `None` outside of a worktree.
pub fn head(folder: &Path) -> Option<String> {
    let head = line(&git_folder(folder)?.join("HEAD"))?;
    if let Some(name) = head.strip_prefix("ref: refs/heads/") {
        return Some(name.to_owned());
    }
    if let Some(name) = head.strip_prefix("ref: ") {
        return Some(name.rsplit('/').next()?.to_owned());
    }
    if !matches!(head.len(), 40 | 64) || !head.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("@{}", &head[..7]))
}

/// Up to 256 references of the repository around `folder`, each name once.
/// Empty outside of a worktree.
pub fn references(folder: &Path) -> Vec<Reference> {
    let Some(own) = git_folder(folder) else {
        return Vec::new();
    };
    // A linked worktree has its own HEAD and shares the references.
    let shared = line(&own.join("commondir")).map_or_else(|| own.clone(), |dir| own.join(dir));
    let mut found = Vec::new();
    let mut entries = ENTRIES;
    for kind in ReferenceKind::ALL {
        loose(
            &shared.join(kind.folder()),
            "",
            kind,
            &mut found,
            &mut entries,
        );
    }
    if found.len() < NAMES
        && let Ok(file) = regular(&shared.join("packed-refs"))
    {
        let mut text = String::new();
        let _ = file.take(64 * 1024).read_to_string(&mut text);
        packed(&text, &mut found);
    }
    found
}

fn packed(text: &str, found: &mut Vec<Reference>) {
    for line in text.lines().filter(|line| !line.starts_with(['#', '^'])) {
        let Some((_, full)) = line.split_once(' ') else {
            continue;
        };
        let Some((kind, name)) = ReferenceKind::ALL
            .into_iter()
            .find_map(|kind| Some((kind, full.strip_prefix(kind.folder())?)))
        else {
            continue;
        };
        if found.iter().any(|reference| reference.name == name) {
            continue;
        }
        found.push(Reference {
            name: name.to_owned(),
            kind,
        });
        if found.len() >= NAMES {
            return;
        }
    }
}

fn loose(
    folder: &Path,
    prefix: &str,
    kind: ReferenceKind,
    found: &mut Vec<Reference>,
    entries: &mut usize,
) {
    if prefix.matches('/').count() >= 16 || !folder.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return;
    }
    let Ok(listing) = fs::read_dir(folder) else {
        return;
    };
    for entry in listing {
        if found.len() >= NAMES || *entries == 0 {
            return;
        }
        *entries -= 1;
        let Ok(entry) = entry else { continue };
        let (Ok(name), Ok(file)) = (entry.file_name().into_string(), entry.file_type()) else {
            continue;
        };
        let name = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if file.is_dir() {
            loose(&entry.path(), &name, kind, found, entries);
        } else if file.is_file() && !name.ends_with("/HEAD") && !name.ends_with(".lock") {
            found.push(Reference { name, kind });
        }
    }
}

fn git_folder(start: &Path) -> Option<PathBuf> {
    for folder in start.ancestors().take(PARENTS) {
        let git = folder.join(".git");
        if git.is_dir() {
            return Some(git);
        }
        if git.is_file()
            && let Some(text) = line(&git)
            && let Some(target) = text.trim().strip_prefix("gitdir:")
        {
            return Some(folder.join(target.trim()));
        }
    }
    None
}

/// The only line of one of Git's small files.
fn line(path: &Path) -> Option<String> {
    let mut text = String::new();
    regular(path)
        .ok()?
        .take(LINE + 1)
        .read_to_string(&mut text)
        .ok()?;
    let value = text.trim_end_matches(['\r', '\n']);
    if text.len() as u64 > LINE || value.is_empty() || value.chars().any(char::is_control) {
        return None;
    }
    Some(value.to_owned())
}

/// Opens without following a link or waiting for a pipe.
fn regular(path: &Path) -> io::Result<fs::File> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW;
    let file = fs::File::from(open(path, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn write(root: &Path, name: &str, text: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn names(folder: &Path) -> Vec<(String, ReferenceKind)> {
        let found = references(folder).into_iter();
        found.map(|found| (found.name, found.kind)).collect()
    }

    #[test]
    fn a_linked_worktree_has_its_own_head_and_shared_references() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        write(root, "tree/.git", "gitdir: ../meta\n");
        write(root, "meta/commondir", "../common\n");
        write(root, "meta/HEAD", "ref: refs/heads/topic/one\n");
        write(root, "common/HEAD", "ref: refs/heads/main\n");
        write(root, "common/refs/heads/main", "");
        let inside = root.join("tree/some/folder");
        fs::create_dir_all(&inside).unwrap();
        assert_eq!(head(&inside).as_deref(), Some("topic/one"));
        assert_eq!(names(&inside), [("main".into(), ReferenceKind::Branch)]);
        assert_eq!(head(root), None);
        assert!(names(root).is_empty());
    }

    #[test]
    fn packed_references_complete_the_loose_ones() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        write(root, ".git/refs/heads/main", "");
        write(root, ".git/refs/heads/main.lock", "");
        write(root, ".git/refs/remotes/origin/HEAD", "");
        write(
            root,
            ".git/packed-refs",
            "# pack-refs with: peeled\n1 refs/heads/main\n2 refs/tags/v1\n^3\n\
             4 refs/remotes/origin/main\n5 refs/stash\n",
        );
        let expected = [
            ("main", ReferenceKind::Branch),
            ("v1", ReferenceKind::Tag),
            ("origin/main", ReferenceKind::Remote),
        ]
        .map(|(name, kind)| (name.to_owned(), kind));
        assert_eq!(names(root), expected);
    }

    #[test]
    fn an_unusual_head_has_no_name() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        write(root, ".git/HEAD", &"a".repeat(40));
        assert_eq!(head(root).as_deref(), Some("@aaaaaaa"));
        for bad in ["123456界", "ref: refs/heads/a\nb", &"a".repeat(4097), ""] {
            write(root, ".git/HEAD", bad);
            assert_eq!(head(root), None, "{bad:.20}");
        }
        fs::remove_file(root.join(".git/HEAD")).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", root.join(".git/HEAD")).unwrap();
        assert_eq!(head(root), None);
    }
}
