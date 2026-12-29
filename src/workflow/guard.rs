//! Preflight rules and bounded exact-state comparison for reviewed effects.
use super::{Catalog, Stash, git::read};
use crate::{Error, validate_ref_label};
use std::path::Path;
pub(super) fn checked_name(s: &str) -> Result<(), Error> {
    validate_ref_label(s)?;
    if s.contains([':', '^', '~', '\\', '?', '*', '[', '@']) {
        return Err(Error::Invalid);
    }
    Ok(())
}
pub(super) fn checked_remote(c: &Catalog, name: &str) -> Result<(), Error> {
    checked_name(name)?;
    if !c.remotes.iter().any(|r| r == name) {
        return Err(Error::Invalid);
    }
    Ok(())
}
pub(super) fn clean(c: &Catalog) -> Result<(), Error> {
    if !c.clean || c.integration.is_some() || !c.conflicts.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(())
}
pub(super) fn idle(c: &Catalog) -> Result<(), Error> {
    if c.integration.is_some() || !c.conflicts.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(())
}
pub(super) fn require_branch(c: &Catalog) -> Result<&str, Error> {
    c.branch.as_deref().ok_or(Error::Invalid)
}
pub(super) fn check_stash(c: &Catalog, s: &Stash) -> Result<(), Error> {
    if c.stashes
        .iter()
        .any(|current| current.id == s.id && current.selector == s.selector)
    {
        Ok(())
    } else {
        Err(Error::Stale)
    }
}
pub(super) fn guard_bytes(bytes: &[u8]) -> u64 {
    crate::diff::fingerprint(bytes)
}
pub(super) fn remote_guard(root: &Path, remote: &str) -> Result<Vec<u64>, Error> {
    // Do not retain URLs in Review or expose them through UI/debug.
    Ok(vec![
        guard_bytes(&read(root, &["remote", "get-url", "--all", remote])?),
        guard_bytes(&read(
            root,
            &["remote", "get-url", "--push", "--all", remote],
        )?),
        guard_bytes(
            &read(
                root,
                &["config", "--get-all", &format!("remote.{remote}.fetch")],
            )
            .unwrap_or_default(),
        ),
    ])
}
pub(super) fn state_guard(root: &Path, c: &Catalog) -> Result<Vec<u64>, Error> {
    // Status alone is not enough: same-status edits and index modifications
    // must invalidate a reviewed stash, merge, conflict replacement or abort.
    let mut out = vec![guard_bytes(
        format!("{:?}", (c.branch.as_ref(), c.head.as_ref(), c.integration)).as_bytes(),
    )];
    for args in [
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"][..],
        &["ls-files", "--stage", "-z"][..],
        &["diff", "--no-ext-diff", "--no-textconv", "--binary"][..],
        &[
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-textconv",
            "--binary",
        ][..],
    ] {
        out.push(guard_bytes(&read(root, args)?));
    }
    Ok(out)
}
