//! Branches, worktrees and joining histories.
use super::*;

pub(super) fn integrate(root: &Path, c: &Catalog, operation: &Operation) -> Result<Plan, Error> {
    clean(c)?;
    head(c)?;
    let merging = |id: &str, kind: &str, name: &str, note: &str| -> Result<Plan, Error> {
        protect_from(root, id)?;
        let new = count(root, &format!("HEAD..{id}"))?;
        if new == 0 {
            return Err(Error::refused(format!("{name} has nothing new.")));
        }
        Ok(Plan::new(
            "Merge",
            format!(
                "Merge {} from {name} ({}) into {}. Conflicts may need your attention.{note}",
                plural(new, "commit"),
                short(id),
                branch(c)?
            ),
            [merge(id, &format!("Merge {kind} '{name}'"), false)],
        ))
    };
    let rebasing = |id: &str, name: &str, note: &str| -> Result<Plan, Error> {
        let own = count(root, &format!("{id}..HEAD"))?;
        let merges = process::lines(
            root,
            &["rev-list", "--count", "--merges", &format!("{id}..HEAD")],
        )?;
        let flattened = if merges.first().is_some_and(|n| n != "0") {
            " Merge commits among them are flattened, so their conflict resolutions may be asked again."
        } else {
            ""
        };
        Ok(Plan::new(
            "Rebase",
            format!("Replay {} of {} on top of {name} ({}). This rewrites them; the old ones stay in Git's reflog.{flattened}{note}", plural(own, "commit"), branch(c)?, short(id)),
            [rebase(root, id)?],
        )
        .risk(Risk::Removes))
    };
    let cached = " Uses the last fetched state.";
    match operation {
        Operation::Merge(name) | Operation::Rebase(name) => {
            if branch(c)? == name {
                return Err(Error::refused("This is the current branch."));
            }
            let (id, kind) = any_branch(root, c, name)?;
            if matches!(operation, Operation::Merge(_)) {
                merging(&id, kind, name, "")
            } else {
                rebasing(&id, name, "")
            }
        }
        Operation::MergeUpstream => {
            let label = upstream(c)?.label();
            merging(
                &commit_id(root, "@{upstream}")?,
                "remote-tracking branch",
                &label,
                cached,
            )
        }
        Operation::RebaseUpstream => {
            let label = upstream(c)?.label();
            rebasing(&commit_id(root, "@{upstream}")?, &label, cached)
        }
        Operation::CherryPick(id) | Operation::Revert(id) => {
            exact_commit(root, id)?;
            if commit_id(root, &format!("{id}^2")).is_ok() {
                return Err(Error::refused(
                    "This is a merge commit. Use Git directly to choose which side to keep.",
                ));
            }
            let pick = matches!(operation, Operation::CherryPick(_));
            if let Ok(parent) = commit_id(root, &format!("{id}^1")) {
                let (from, to) = if pick {
                    (parent.as_str(), id.as_str())
                } else {
                    (id.as_str(), parent.as_str())
                };
                protect(root, &[&added(from, to)])?;
            }
            let onto = c.branch.as_deref().unwrap_or("a detached HEAD");
            Ok(if pick {
                Plan::new(
                    "Cherry-pick",
                    format!("Copy commit {} onto {onto}.", short(id)),
                    [git(["cherry-pick", id])],
                )
            } else {
                Plan::new(
                    "Revert",
                    format!("Add a commit to {onto} that undoes {}.", short(id)),
                    [git(["revert", "--no-edit", id])],
                )
            })
        }
        _ => Err(Error::Invalid),
    }
}

pub(super) fn branches(root: &Path, c: &Catalog, operation: &Operation) -> Result<Plan, Error> {
    let leaving = |target: &str, title, details: String, args: Vec<&str>| -> Result<Plan, Error> {
        idle(c)?;
        if c.head.is_some() {
            protect_from(root, target)?;
        }
        let mut steps = leave_detached(root, c)?;
        let note = if steps.is_empty() {
            ""
        } else {
            " Your commits without a branch are kept under Recovery."
        };
        steps.push(git(args));
        Ok(Plan::new(title, format!("{details}{note}"), steps))
    };
    match operation {
        Operation::SwitchBranch(name) => {
            let id = local_branch(root, name)?;
            if c.branch.as_deref() == Some(name) {
                return Err(Error::refused("This branch is already checked out."));
            }
            leaving(
                &id,
                "Switch branch",
                format!(
                    "Switch to {name} ({}). Uncommitted changes come along, or Git refuses.",
                    short(&id)
                ),
                vec!["switch", "--quiet", "--no-guess", name],
            )
        }
        Operation::SwitchCommit(id) => {
            exact_commit(root, id)?;
            leaving(
                id,
                "Look at commit",
                format!(
                    "Check out {} without a branch. Create a branch before committing there.",
                    short(id)
                ),
                vec!["switch", "--quiet", "--detach", id],
            )
        }
        Operation::CreateBranch {
            name,
            start,
            switch,
        } => {
            check_name(name)?;
            if local_branch(root, name).is_ok() {
                return Err(Error::refused(format!("{name} already exists.")));
            }
            let Some(head) = c.head.as_deref() else {
                if start.is_some() || !switch {
                    return Err(Error::refused("There are no commits yet."));
                }
                return Ok(Plan::new(
                    "Create branch",
                    format!("Start on {name} instead."),
                    [git(["switch", "--quiet", "--create", name])],
                ));
            };
            let id = match start {
                Some(start) => commit_id(root, start).map_err(|_| {
                    Error::refused(format!("“{start}” is not a branch, tag or commit."))
                })?,
                None => head.to_owned(),
            };
            let details = format!(
                "Create {name} at {}{}.",
                short(&id),
                if *switch { " and switch to it" } else { "" }
            );
            if !switch {
                return Ok(Plan::new(
                    "Create branch",
                    details,
                    [git(["branch", "--no-track", "--", name, &id])],
                ));
            }
            if id == head {
                // The new branch keeps the current commit and every change.
                return Ok(Plan::new(
                    "Create branch",
                    details,
                    [git(["switch", "--quiet", "--create", name])],
                ));
            }
            leaving(
                &id,
                "Create branch",
                details,
                vec!["switch", "--quiet", "--no-track", "--create", name, &id],
            )
        }
        Operation::TrackRemote(remote_branch) => {
            if !c.remote_branches.contains(remote_branch) {
                return Err(Error::Stale);
            }
            let name = c
                .remotes
                .iter()
                .filter_map(|r| remote_branch.strip_prefix(r.as_str())?.strip_prefix('/'))
                .min_by_key(|name| name.len())
                .ok_or(Error::Invalid)?;
            check_name(name)?;
            if local_branch(root, name).is_ok() {
                return Err(Error::refused(format!(
                    "A local branch named {name} already exists."
                )));
            }
            let full = format!("refs/remotes/{remote_branch}");
            let id = commit_id(root, &full)?;
            leaving(
                &id,
                "Check out remote branch",
                format!(
                    "Create {name} at {remote_branch} ({}), follow it and switch.",
                    short(&id)
                ),
                vec!["switch", "--quiet", "--create", name, "--track", &full],
            )
            .map(|plan| plan.guard([hash(id.as_bytes())]))
        }
        Operation::RenameBranch { from, to } => {
            let id = local_branch(root, from)?;
            check_name(to)?;
            if local_branch(root, to).is_ok() {
                return Err(Error::refused(format!("{to} already exists.")));
            }
            Ok(Plan::new(
                "Rename branch",
                format!("Rename {from} to {to}. A branch on a remote keeps its name."),
                [git(["branch", "--move", "--", from, to])],
            )
            .guard([hash(id.as_bytes())]))
        }
        Operation::SetUpstream { branch, upstream } => {
            local_branch(root, branch)?;
            match upstream {
                Some(label) => {
                    if !c.remote_branches.contains(label) {
                        return Err(Error::refused(format!(
                            "There is no fetched remote branch named {label}."
                        )));
                    }
                    let option = format!("--set-upstream-to=refs/remotes/{label}");
                    Ok(Plan::new(
                        "Follow remote branch",
                        format!("{branch} will pull from and push to {label}."),
                        [git(["branch", "--quiet", &option, "--", branch])],
                    ))
                }
                None => Ok(Plan::new(
                    "Stop following",
                    format!("{branch} will no longer follow a remote branch."),
                    [git(["branch", "--unset-upstream", "--", branch])],
                )),
            }
        }
        Operation::DeleteBranch { name, unmerged } => {
            let id = local_branch(root, name)?;
            if c.branch.as_deref() == Some(name) {
                return Err(Error::refused(
                    "Switch to another branch before deleting this one.",
                ));
            }
            let guard = [hash(id.as_bytes())];
            if !unmerged {
                return Ok(Plan::new(
                    "Delete branch",
                    format!(
                        "Delete {name} ({}). Git refuses if its commits are not merged.",
                        short(&id)
                    ),
                    [git(["branch", "--quiet", "--delete", "--", name])],
                )
                .risk(Risk::Removes)
                .guard(guard));
            }
            let steps = vec![
                Step::Keep(Kept::Commit {
                    id: id.clone(),
                    kind: format!("branch/{name}"),
                    reason: format!("Deleted branch {name}"),
                }),
                git(["branch", "--quiet", "--delete", "--force", "--", name]),
            ];
            Ok(Plan::new("Delete unmerged branch", format!("Delete {name} ({}) even if its commits are merged nowhere. They are kept under Recovery.", short(&id)), steps)
                .risk(Risk::Removes)
                .guard(guard))
        }
        _ => Err(Error::Invalid),
    }
}

pub(super) fn worktrees(root: &Path, c: &Catalog, operation: &Operation) -> Result<Plan, Error> {
    let known = |path: &Path| {
        c.worktrees
            .iter()
            .find(|w| w.path == path)
            .ok_or(Error::Stale)
    };
    match operation {
        Operation::WorktreeAdd {
            path,
            branch,
            create,
        } => {
            head(c)?;
            if !path.is_absolute() {
                return Err(Error::refused("Enter an absolute folder."));
            }
            if path.starts_with(root) {
                return Err(Error::refused("Choose a folder outside this worktree."));
            }
            let mut args = ["worktree", "add", "--quiet", "--no-guess-remote"]
                .map(OsString::from)
                .to_vec();
            if *create {
                check_name(branch)?;
                if local_branch(root, branch).is_ok() {
                    return Err(Error::refused(format!("{branch} already exists.")));
                }
                args.extend(["--no-track", "-b", branch, "--"].map(OsString::from));
                args.extend([path.into(), "HEAD".into()]);
            } else {
                local_branch(root, branch)?;
                args.extend(["--".into(), path.into(), branch.into()]);
            }
            let verb = if *create { "new branch " } else { "" };
            Ok(Plan::new(
                "Add worktree",
                format!("Check out {verb}{branch} in {}.", label(path)),
                [git(args)],
            ))
        }
        Operation::WorktreeRemove(path) => {
            let found = known(path)?;
            if found.main || found.current {
                return Err(Error::refused(
                    "This worktree is in use. Only another linked worktree can be removed.",
                ));
            }
            if found.locked.is_some() {
                return Err(Error::refused("This worktree is locked. Unlock it first."));
            }
            if found.missing {
                return Err(Error::refused(
                    "Its folder is gone. Forget missing worktrees instead.",
                ));
            }
            let inside = crate::workflow::catalog(path)?;
            if !inside.clean || inside.integration.is_some() {
                return Err(Error::refused(
                    "This worktree has changes or an unfinished operation.",
                ));
            }
            let args = [
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
                "-z",
            ];
            let ignored = read(path, &args)?;
            let names: Vec<String> = fields(&ignored).map(crate::path::escape).collect();
            let mut steps = Vec::new();
            if let Some(id) = found.head.as_ref().filter(|_| found.branch.is_none()) {
                steps = orphan(root, id, &format!("detached-{}", short(id)), None)?;
            }
            steps.push(with_path(&["worktree", "remove", "--"], path));
            let (note, risk) = match names.as_slice() {
                [] => (String::new(), Risk::Removes),
                names => (
                    format!(
                        "\n\nThis also deletes ignored files for good: {}{}.",
                        names[..names.len().min(5)].join(", "),
                        if names.len() > 5 {
                            format!(" and {} more", names.len() - 5)
                        } else {
                            String::new()
                        }
                    ),
                    Risk::Permanent,
                ),
            };
            Ok(Plan::new(
                "Remove worktree",
                format!(
                    "Delete the folder {}. Its branch and commits stay.{note}",
                    label(path)
                ),
                steps,
            )
            .risk(risk)
            .guard([
                hash(&ignored),
                hash(format!("{:?}", inside.head).as_bytes()),
            ]))
        }
        Operation::WorktreeLock(path) | Operation::WorktreeUnlock(path) => {
            let found = known(path)?;
            let lock = matches!(operation, Operation::WorktreeLock(_));
            if found.main || found.locked.is_some() == lock {
                return Err(Error::Stale);
            }
            Ok(if lock {
                Plan::new(
                    "Lock worktree",
                    format!("Protect {} from being removed or forgotten.", label(path)),
                    [with_path(&["worktree", "lock", "--"], path)],
                )
            } else {
                Plan::new(
                    "Unlock worktree",
                    format!("Allow {} to be removed.", label(path)),
                    [with_path(&["worktree", "unlock", "--"], path)],
                )
            })
        }
        Operation::WorktreePrune => {
            let missing: Vec<_> = c.worktrees.iter().filter(|w| w.missing).collect();
            if missing.is_empty() {
                return Err(Error::refused("No worktree is missing."));
            }
            let mut steps = Vec::new();
            let mut details = "Forget these worktrees, including anything staged in them. Cancel if their drive is only disconnected.\n".to_owned();
            for worktree in missing {
                details.push_str(&format!("\n- {}", label(&worktree.path)));
                if let Some(id) = worktree.head.as_ref().filter(|_| worktree.branch.is_none()) {
                    steps.extend(orphan(root, id, &format!("detached-{}", short(id)), None)?);
                }
            }
            steps.push(git(["worktree", "prune", "--expire=now"]));
            Ok(Plan::new("Forget missing worktrees", details, steps).risk(Risk::Permanent))
        }
        _ => Err(Error::Invalid),
    }
}

/// Commits that only a detached HEAD reaches would be lost when leaving it.
fn leave_detached(root: &Path, c: &Catalog) -> Result<Vec<Step>, Error> {
    match &c.head {
        Some(id) if c.branch.is_none() => {
            orphan(root, id, &format!("detached-{}", short(id)), None)
        }
        _ => Ok(Vec::new()),
    }
}

/// A local branch, or else a remote-tracking one.
fn any_branch(root: &Path, c: &Catalog, name: &str) -> Result<(String, &'static str), Error> {
    check_name(name)?;
    if let Ok(id) = commit_id(root, &format!("refs/heads/{name}")) {
        return Ok((id, "branch"));
    }
    if c.remote_branches.iter().any(|b| b == name) {
        return commit_id(root, &format!("refs/remotes/{name}"))
            .map(|id| (id, "remote-tracking branch"));
    }
    Err(Error::refused(format!("There is no branch named {name}.")))
}

fn label(path: &Path) -> String {
    crate::path::escape(path.as_os_str().as_encoded_bytes())
}
