//! Deciding an unfinished integration.
use super::*;

pub(super) fn conflicts(root: &Path, c: &Catalog, operation: &Operation) -> Result<Plan, Error> {
    let unresolved = |path: &RepoPath| {
        if c.conflicts.contains(path) {
            Ok(())
        } else {
            Err(Error::Stale)
        }
    };
    let remove = |path: &RepoPath| {
        with_path(
            &["rm", "--quiet", "--force", "--ignore-unmatch", "--"],
            path.as_path(),
        )
    };
    let keep = |path: &RepoPath| {
        Step::Keep(Kept::Files {
            reason: format!("Conflicted version of {path}"),
            paths: vec![path.clone()],
        })
    };
    match operation {
        Operation::Resolve { path, side } => {
            unresolved(path)?;
            unblocked(root, path)?;
            let found = conflict(root, path)?;
            let (chosen, flag, name) = match side {
                ConflictSide::Ours => (&found.ours, "--ours", "ours"),
                ConflictSide::Theirs => (&found.theirs, "--theirs", "theirs"),
            };
            let (what, step) = if chosen.is_some() {
                (
                    format!(
                        "Replace {path} with the version from “{name}”. Check it, then mark it resolved."
                    ),
                    with_path(&["checkout", "--quiet", flag, "--"], path.as_path()),
                )
            } else {
                (
                    format!(
                        "“{name}” deleted {path}. Delete it here as well, which resolves the conflict."
                    ),
                    remove(path),
                )
            };
            Ok(Plan::new(
                "Use one side",
                format!("{what} A copy of the current file is kept under Recovery."),
                [keep(path), step],
            )
            .risk(Risk::Removes))
        }
        Operation::MarkResolved { path, with_markers } => {
            unresolved(path)?;
            if !with_markers {
                conflict::require_resolved(root, path)?;
            }
            let exists = std::fs::symlink_metadata(root.join(path)).is_ok();
            let (details, step) = if exists {
                (
                    format!("Stage {path} as it is on disk."),
                    with_path(&["add", "--"], path.as_path()),
                )
            } else {
                (
                    format!("{path} does not exist on disk. Stage its deletion."),
                    remove(path),
                )
            };
            Ok(Plan::new("Mark resolved", details, [step]))
        }
        _ => {
            let integration = c.integration.ok_or_else(|| {
                Error::refused("No merge, rebase, cherry-pick or revert is in progress.")
            })?;
            let name = integration.name();
            if !matches!(operation, Operation::Continue) {
                undeleted(root)?;
                if integration == crate::workflow::Integration::Rebase
                    && matches!(operation, Operation::Abort)
                {
                    // The original tip can contain files absent from both HEAD and the
                    // index when a replay stops before the commit that added them.
                    let (_, repo) = crate::repository::open_trusted(root)?;
                    let dir = repo.git_dir();
                    let backend = if dir.join("rebase-merge").is_dir() {
                        "rebase-merge"
                    } else {
                        "rebase-apply"
                    };
                    let original = std::fs::read_to_string(dir.join(backend).join("orig-head"))
                        .map_err(|_| Error::Status)?;
                    let tip = original.trim_end();
                    exact_commit(root, tip)?;
                    protect(
                        root,
                        &[&[
                            "diff",
                            "--cached",
                            "--no-renames",
                            "--name-only",
                            "-z",
                            "--diff-filter=DT",
                            tip,
                            "--",
                        ]],
                    )?;
                }
            }
            let keep = Step::Keep(Kept::Everything {
                reason: format!("Files before leaving a {name}"),
            });
            match operation {
                Operation::Continue => {
                    if !c.conflicts.is_empty() {
                        return Err(Error::refused("Resolve the conflicts first."));
                    }
                    Ok(Plan::new("Continue", format!("Continue the {name} with what is staged."), [git([name, "--continue"])]))
                }
                Operation::Skip => {
                    if integration == crate::workflow::Integration::Merge {
                        return Err(Error::refused("A merge has no steps to skip."));
                    }
                    Ok(Plan::new("Skip commit", format!("Leave the current commit out of the {name}. Your edits to it are kept under Recovery."), [keep, git([name, "--skip"])]).risk(Risk::Removes))
                }
                _ => Ok(Plan::new("Abort", format!("Stop the {name} and go back to how things were. Conflict resolutions and other edits are kept under Recovery."), [keep, git([name, "--abort"])]).risk(Risk::Removes)),
            }
        }
    }
}
