//! Local branches and the rules for reference names.
use crate::{
    Error,
    process::{fields, read},
};
use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// Local branch metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    /// Short branch name (e.g. `"main"`). Names that are not UTF-8 are shown
    /// with replacement characters, and operations refuse them.
    pub name: String,
    /// True if HEAD currently points to this branch.
    pub current: bool,
    /// Commit the branch points to.
    pub target: String,
    /// Remote-tracking branch it follows, such as `origin/main`.
    pub upstream: Option<String>,
    /// The worktree that has this branch checked out, if any.
    pub worktree: Option<PathBuf>,
}

/// Local branches, the current one first.
pub(crate) fn branches(root: &Path) -> Result<Vec<Branch>, Error> {
    let format = "--format=%(refname:strip=2)%00%(objectname)%00%(HEAD)%00%(upstream:short)%00%(worktreepath)%00";
    let mut bytes = read(root, &["for-each-ref", format, "refs/heads"])?;
    // Each record ends in a NUL and a newline.
    bytes.pop_if(|last| *last == b'\n');
    let values: Vec<&[u8]> = fields(&bytes).collect();
    let mut branches = Vec::new();
    for record in values.chunks(5) {
        let [name, target, head, upstream, worktree] = record else {
            return Err(Error::Status);
        };
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        branches.push(Branch {
            name: text(name.strip_prefix(b"\n").unwrap_or(name)),
            target: text(target),
            current: *head == b"*",
            upstream: (!upstream.is_empty()).then(|| text(upstream)),
            worktree: (!worktree.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(worktree))),
        });
    }
    branches.sort_by(|a, b| b.current.cmp(&a.current).then_with(|| a.name.cmp(&b.name)));
    Ok(branches)
}

/// Accept a branch, tag or remote name exactly when Git does, and never one
/// that could be read as an option.
pub(crate) fn check_name(name: &str) -> Result<(), Error> {
    let component =
        |part: &str| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock");
    let valid = !name.starts_with('-')
        && name != "@"
        && name != "HEAD"
        && !name.contains("..")
        && !name.contains("@{")
        && !name.ends_with('.')
        && name.split('/').all(component)
        && !name
            .chars()
            .any(|c| c.is_control() || c == char::REPLACEMENT_CHARACTER || " ~^:?*[\\".contains(c));
    if valid {
        Ok(())
    } else {
        Err(Error::refused(format!(
            "“{}” is not a name Git accepts.",
            crate::path::escape(name.as_bytes())
        )))
    }
}
