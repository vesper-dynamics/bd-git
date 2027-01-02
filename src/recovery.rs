//! Copies of work that an operation is about to remove.
//!
//! Each copy is a commit shaped like a stash under `refs/bd-git/recovery/`.
//! Git never expires it and ordinary pushes do not send it. It stays until the
//! person removes it.
use crate::{
    Error, RepoPath,
    process::{self, fields, read},
    repository::valid_id,
};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const PREFIX: &str = "refs/bd-git/recovery/";

/// What a recovery copy holds, and so how it is brought back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryKind {
    /// File changes, applied to the worktree like a stash.
    Changes,
    /// The last commit of a deleted branch with this name.
    Branch(String),
}

/// Work that was kept before an operation removed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recovery {
    /// Full reference that keeps the copy.
    pub reference: String,
    /// Commit holding it. Compare it with [`diff_commit`](crate::diff_commit).
    pub id: String,
    /// What it holds.
    pub kind: RecoveryKind,
    /// Why it was kept.
    pub reason: String,
    /// When it was kept, in Unix seconds.
    pub timestamp: i64,
}

/// Which work is about to go.
pub(crate) enum Scope<'a> {
    /// These files on disk, compared with their staged version.
    Disk(&'a [RepoPath]),
    /// The staged version of these files.
    Staged(&'a [RepoPath]),
    /// Every tracked file, staged and on disk.
    All,
}

/// A private index beside the real one, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(git_dir: &Path) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        Self(git_dir.join(format!("bd-git-recovery-{}-{number}", std::process::id())))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

/// Keep a copy before removing work. Nothing may be removed if this fails.
/// Returns None if there was nothing to keep.
pub(crate) fn save(root: &Path, reason: &str, scope: Scope<'_>) -> Result<Option<String>, Error> {
    let (_, repo) = crate::repository::open_trusted(root)?;
    let head = repo
        .head()
        .map_err(|_| Error::Head)?
        .id()
        .map(|id| id.to_string());
    let none = "0".repeat(repo.object_hash().len_in_hex());
    let scratch = Scratch::new(repo.git_dir());
    let index = Some(scratch.0.as_path());
    let write = |args: &[&str], input: &[u8]| process::write(root, args, input, index);
    let start = || match &head {
        Some(head) => write(&["read-tree", head], b""),
        None => write(&["read-tree", "--empty"], b""),
    };
    let listed = |paths: &[RepoPath]| {
        let mut input = Vec::new();
        for path in paths {
            input.extend_from_slice(path.as_bytes());
            input.push(0);
        }
        input
    };
    // Replace the given entries with what the real index holds for them. An
    // entry with a conflict keeps the version from HEAD.
    let copy_staged = |only: Option<&[RepoPath]>| -> Result<(), Error> {
        let mut args: Vec<&OsStr> = ["ls-files", "--stage", "-z"].map(OsStr::new).to_vec();
        // A long list is filtered below instead of growing the command line.
        if let Some(paths) = only.filter(|paths| paths.len() <= 100) {
            args.push(OsStr::new("--"));
            args.extend(paths.iter().map(RepoPath::as_os_str));
        }
        let entries = read(root, &args)?;
        let mut input = Vec::new();
        let mut unmerged = Vec::new();
        for field in fields(&entries) {
            let tab = field
                .iter()
                .position(|&b| b == b'\t')
                .ok_or(Error::Status)?;
            if only.is_some_and(|paths| !paths.iter().any(|p| p.as_bytes() == &field[tab + 1..])) {
                continue;
            }
            if field[..tab].ends_with(b" 0") {
                input.extend_from_slice(field);
                input.push(0);
            } else {
                unmerged.push(field[tab + 1..].to_vec());
            }
        }
        match only {
            Some(paths) => {
                let staged: Vec<&[u8]> = fields(&entries)
                    .filter_map(|f| f.splitn(2, |&b| b == b'\t').nth(1))
                    .collect();
                for path in paths.iter().filter(|p| !staged.contains(&p.as_bytes())) {
                    input.extend_from_slice(format!("0 {none}\t").as_bytes());
                    input.extend_from_slice(path.as_bytes());
                    input.push(0);
                }
            }
            None if unmerged.is_empty() => {
                write(&["read-tree", "--empty"], b"")?;
            }
            None => {}
        }
        write(
            &["update-index", "--add", "--replace", "-z", "--index-info"],
            &input,
        )
        .map(drop)
    };
    let tree = || write(&["write-tree"], b"").map(text);

    start()?;
    let base_tree;
    let staged_tree;
    let disk_tree = match scope {
        Scope::Disk(paths) => {
            copy_staged(Some(paths))?;
            base_tree = tree()?;
            staged_tree = base_tree.clone();
            write(
                &[
                    "update-index",
                    "--add",
                    "--replace",
                    "--remove",
                    "-z",
                    "--stdin",
                ],
                &listed(paths),
            )?;
            tree()?
        }
        Scope::Staged(paths) => {
            base_tree = tree()?;
            copy_staged(Some(paths))?;
            staged_tree = tree()?;
            staged_tree.clone()
        }
        Scope::All => {
            base_tree = tree()?;
            copy_staged(None)?;
            staged_tree = tree()?;
            let tracked = read(root, &["ls-files", "-z"])?;
            write(
                &[
                    "update-index",
                    "--add",
                    "--replace",
                    "--remove",
                    "-z",
                    "--stdin",
                ],
                &tracked,
            )?;
            tree()?
        }
    };
    // Check the actual blob that would be kept, including any filters
    // applied by update-index. Never discard bytes Git normalized away.
    if !matches!(scope, Scope::Staged(_)) {
        for entry in crate::status::entries(root, None)? {
            if entry.worktree.is_none()
                || entry.is_untracked()
                || matches!(scope, Scope::Disk(paths) if !paths.contains(&entry.path))
            {
                continue;
            }
            let path = &entry.path;
            let file = root.join(path);
            match std::fs::symlink_metadata(&file) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return Err(Error::Status),
                Ok(m) if m.is_symlink() => continue,
                Ok(m) if !m.is_file() => {
                    return Err(Error::refused(format!("Cannot keep {path} as a file.")));
                }
                _ => {}
            }
            let raw = read(
                root,
                &[
                    OsStr::new("hash-object"),
                    OsStr::new("--no-filters"),
                    OsStr::new("--"),
                    path.as_os_str(),
                ],
            )?;
            let saved = read(
                root,
                &[
                    OsStr::new("ls-tree"),
                    OsStr::new("-z"),
                    OsStr::new("--format=%(objectname)"),
                    OsStr::new(&disk_tree),
                    OsStr::new("--"),
                    path.as_os_str(),
                ],
            )?;
            if raw.strip_suffix(b"\n") != saved.strip_suffix(b"\0") || saved.is_empty() {
                return Err(Error::refused(format!(
                    "Git changes the bytes of {path} when saving it. Keep an exact copy outside the repository first."
                )));
            }
        }
    }
    if disk_tree == base_tree && staged_tree == base_tree {
        return Ok(None);
    }
    let commit = |tree: &str, parents: &[&str], message: &str| {
        let mut args = vec!["commit-tree", tree];
        for parent in parents {
            args.extend(["-p", parent]);
        }
        let mut command = process::command(root);
        command.args(args);
        // A missing identity must not stop the copy.
        for role in ["AUTHOR", "COMMITTER"] {
            command
                .env(format!("GIT_{role}_NAME"), "bd-git")
                .env(format!("GIT_{role}_EMAIL"), "recovery@localhost");
        }
        process::finish(command.stdout(Stdio::piped()), message.as_bytes()).map(text)
    };
    let base = commit(&base_tree, head.as_deref().as_slice(), reason)?;
    let staged = commit(&staged_tree, &[&base], reason)?;
    let id = commit(&disk_tree, &[&base, &staged], reason)?;
    keep(root, &id, "changes", reason)?;
    Ok(Some(id))
}

/// Keep an existing commit reachable under a new recovery reference.
pub(crate) fn keep(root: &Path, id: &str, kind: &str, reason: &str) -> Result<(), Error> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let reference = format!(
        "{PREFIX}{:013}-{}-{}/{kind}",
        now.as_millis(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    // An all-zero old value refuses to replace an existing reference.
    let none = "0".repeat(id.len());
    process::write(
        root,
        &[
            "update-ref",
            "--create-reflog",
            "-m",
            reason,
            &reference,
            id,
            &none,
        ],
        b"",
        None,
    )
    .map(drop)
}

/// Everything kept so far, newest first.
pub(crate) fn list(root: &Path) -> Result<Vec<Recovery>, Error> {
    let format = "--format=%(refname)%00%(objectname)%00%(contents:subject)%00";
    let mut bytes = read(root, &["for-each-ref", "--sort=-refname", format, PREFIX])?;
    bytes.pop_if(|last| *last == b'\n');
    let values: Vec<String> = fields(&bytes)
        .map(|field| String::from_utf8_lossy(field).into_owned())
        .collect();
    let mut found = Vec::new();
    for record in values.chunks(3) {
        let [reference, id, subject] = record else {
            return Err(Error::Status);
        };
        let reference = reference.trim_start_matches('\n');
        let Some((stamp, kind)) = reference
            .strip_prefix(PREFIX)
            .and_then(|r| r.split_once('/'))
        else {
            continue;
        };
        let millis = stamp.split('-').next().and_then(|s| s.parse::<i64>().ok());
        let (kind, reason) = match kind.strip_prefix("branch/") {
            Some(name) => (
                RecoveryKind::Branch(name.into()),
                format!("Deleted branch {name}: {subject}"),
            ),
            None if kind == "changes" => (RecoveryKind::Changes, subject.clone()),
            None => continue,
        };
        if !valid_id(id) {
            return Err(Error::Status);
        }
        found.push(Recovery {
            reference: reference.into(),
            id: id.clone(),
            kind,
            reason,
            timestamp: millis.unwrap_or(0) / 1000,
        });
    }
    Ok(found)
}
