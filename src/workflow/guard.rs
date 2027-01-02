//! Preflight rules and the exact-state comparison behind every review.
use super::{Catalog, Stash};
use crate::{
    Error, RepoPath,
    diff::Fnv,
    process::{READ_LIMIT, fields, fingerprint, lines, read},
    status::overwritten,
};
use std::{collections::BTreeSet, path::Path};

pub(super) fn hash(bytes: &[u8]) -> u64 {
    let mut hash = Fnv::default();
    hash.add(bytes);
    hash.finish()
}

pub(super) fn known_remote(c: &Catalog, name: &str) -> Result<(), Error> {
    if c.remotes.iter().any(|r| r == name) {
        Ok(())
    } else {
        Err(Error::refused(format!("There is no remote named {name}.")))
    }
}

pub(super) fn idle(c: &Catalog) -> Result<(), Error> {
    if let Some(integration) = c.integration {
        return Err(Error::refused(format!(
            "Finish or abort the current {} first.",
            integration.name()
        )));
    }
    if !c.conflicts.is_empty() {
        return Err(Error::refused("Resolve the conflicts first."));
    }
    Ok(())
}

/// Tracked files must be clean, so that an abort cannot touch other work.
/// Untracked files may stay; see [`protect`].
pub(super) fn clean(c: &Catalog) -> Result<(), Error> {
    idle(c)?;
    if c.tracked_clean {
        Ok(())
    } else {
        Err(Error::refused("Commit or stash your changes first."))
    }
}

pub(super) fn branch(c: &Catalog) -> Result<&str, Error> {
    c.branch
        .as_deref()
        .ok_or_else(|| Error::refused("No branch is checked out."))
}

pub(super) fn head(c: &Catalog) -> Result<&str, Error> {
    c.head
        .as_deref()
        .ok_or_else(|| Error::refused("There are no commits yet."))
}

pub(super) fn known_stash(c: &Catalog, s: &Stash) -> Result<(), Error> {
    if c.stashes
        .iter()
        .any(|now| now.id == s.id && now.selector == s.selector)
    {
        Ok(())
    } else {
        Err(Error::Stale)
    }
}

/// Files that `args` lists as new, which must not replace untracked work.
pub(super) fn protect(root: &Path, listings: &[&[&str]]) -> Result<(), Error> {
    let mut incoming = BTreeSet::new();
    for args in listings {
        // All producers use -z. Even a leading LF belongs to the name.
        for name in fields(&read(root, args)?) {
            if !name.is_empty() {
                incoming.insert(RepoPath::new(name)?);
            }
        }
    }
    refuse_lost(root, &incoming)
}

/// Refuse if writing these tracked paths would replace something untracked.
pub(super) fn refuse_lost(root: &Path, incoming: &BTreeSet<RepoPath>) -> Result<(), Error> {
    let lost = overwritten(root, incoming)?;
    let Some(first) = lost.first() else {
        return Ok(());
    };
    let more = match lost.len() - 1 {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    Err(Error::refused(format!(
        "This would overwrite {first}{more}, which Git does not track. Move or rename it first."
    )))
}

/// Protect files when going from HEAD to `target`.
pub(super) fn protect_from(root: &Path, target: &str) -> Result<(), Error> {
    protect(root, &[&added("HEAD", target)])
}

/// Arguments that list what `to` adds compared with `from`, by exact IDs.
pub(super) fn added<'a>(from: &'a str, to: &'a str) -> [&'a str; 8] {
    [
        "diff-tree",
        "-r",
        "-z",
        "--name-only",
        "--no-renames",
        "--diff-filter=AT",
        from,
        to,
    ]
}

pub(super) fn tracking(root: &Path) -> Result<String, Error> {
    let name = crate::process::one(root, &["rev-parse", "--symbolic-full-name", "@{upstream}"])?;
    if !name.starts_with("refs/remotes/") || name.contains(char::REPLACEMENT_CHARACTER) {
        return Err(Error::refused("Cannot identify the upstream tracking ref."));
    }
    Ok(name)
}

pub(super) fn remote_guard(root: &Path, remote: &str) -> Result<Vec<u64>, Error> {
    // URLs are only hashed, so a review never carries a password.
    Ok(vec![
        hash(&read(root, &["remote", "get-url", "--all", remote])?),
        hash(&read(
            root,
            &["remote", "get-url", "--push", "--all", remote],
        )?),
        hash(
            &crate::process::read_bounded(
                root,
                &[
                    "config",
                    "--null",
                    "--get-all",
                    &format!("remote.{remote}.fetch"),
                ],
                READ_LIMIT,
                &[0, 1], // A remote may have no configured fetch refspec.
            )?
            .ok_or(Error::Status)?,
        ),
    ])
}

/// Include contents and modes, not just the names porcelain reports.
/// Do not read through links or block on special files.
pub(super) fn other_files(root: &Path, ignored: bool) -> Result<(Vec<String>, Vec<u64>), Error> {
    let mut args = vec!["ls-files", "--others", "--exclude-standard", "-z"];
    if ignored {
        args.push("--ignored");
    }
    let listed = read(root, &args)?;
    let mut names = Vec::new();
    let mut guard = vec![hash(&listed)];
    for field in fields(&listed) {
        let path = RepoPath::new(field)?;
        let file = root.join(&path);
        guard.push(disk_id(&file)?.ok_or(Error::Stale)?);
        names.push(path.to_string());
    }
    Ok((names, guard))
}

/// Everything an operation could depend on. Status alone is not enough: an
/// edit that keeps the same status must invalidate a review as well.
pub(super) fn state_guard(
    root: &Path,
    git_dir: &Path,
    c: &Catalog,
    index: u64,
) -> Result<Vec<u64>, Error> {
    let mut out = vec![hash(
        format!("{:?}", (&c.branch, &c.head, c.integration)).as_bytes(),
    )];
    out.push(index);
    let plain = [
        "--no-ext-diff",
        "--no-textconv",
        "--full-index",
        "--no-color",
    ];
    for args in [
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"][..],
        &[&["diff"][..], &plain].concat(),
        &[&["diff", "--cached"][..], &plain].concat(),
    ] {
        out.push(fingerprint(root, args)?);
    }
    for path in &c.conflicts {
        // A combined diff leaves out parts that equal one side.
        out.push(disk_id(&root.join(path))?.unwrap_or(0));
    }
    if c.integration.is_none() {
        return Ok(out);
    }
    for marker in [
        "MERGE_HEAD",
        "MERGE_MSG",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "ORIG_HEAD",
        "rebase-merge/head-name",
        "rebase-merge/onto",
        "rebase-merge/orig-head",
        "rebase-merge/stopped-sha",
        "rebase-merge/msgnum",
        "rebase-apply/next",
        "rebase-apply/orig-head",
    ] {
        let path = git_dir.join(marker);
        out.push(match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() && meta.len() <= READ_LIMIT as u64 => {
                hash(&std::fs::read(path).map_err(|_| Error::Status)?)
            }
            Ok(_) => return Err(Error::Status),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(_) => return Err(Error::Status),
        });
    }
    Ok(out)
}

/// How many commits `range` contains.
pub(super) fn count(root: &Path, range: &str) -> Result<u64, Error> {
    let count = lines(root, &["rev-list", "--count", "--end-of-options", range])?;
    count
        .first()
        .and_then(|n| n.parse().ok())
        .ok_or(Error::Status)
}

pub(super) fn disk_id(file: &Path) -> Result<Option<u64>, Error> {
    use std::{
        fs,
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let meta = match fs::symlink_metadata(file) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::Status),
    };
    let mut digest = Fnv::default();
    digest.add(&meta.mode().to_le_bytes());
    if meta.is_symlink() {
        digest.add(
            fs::read_link(file)
                .map_err(|_| Error::Status)?
                .as_os_str()
                .as_encoded_bytes(),
        );
    } else if meta.is_file() {
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        let mut input = fs::OpenOptions::new()
            .read(true)
            .custom_flags(flags.bits() as i32)
            .open(file)
            .map_err(|_| Error::Status)?;
        let mut buf = [0; 65536];
        loop {
            let n = input.read(&mut buf).map_err(|_| Error::Status)?;
            if n == 0 {
                break;
            }
            digest.add(&buf[..n]);
        }
    } else {
        return Err(Error::refused(
            "Cannot safely review a directory or special file.",
        ));
    }
    Ok(Some(digest.finish()))
}
