//! Commits, files on disk, stashes and kept copies.
use super::*;

pub(super) fn commit(root: &Path, c: &Catalog, operation: &Operation) -> Result<Plan, Error> {
    if c.integration.is_some() {
        return Err(Error::refused(
            "Continue or abort the current operation instead.",
        ));
    }
    idle(c)?;
    let staged = entries(root, None)?
        .iter()
        .filter(|f| f.staged.is_some())
        .count() as u64;
    let published = c.divergence.is_some_and(|(ahead, _)| ahead == 0);
    let warning = if published {
        "\n\nThis commit is already on the remote, so your branch and the remote will differ."
    } else {
        ""
    };
    match operation {
        Operation::Commit(text) => {
            if staged == 0 {
                return Err(Error::refused("Stage something first."));
            }
            let text = message(text)?;
            let step = with_input(
                network(["commit", "--quiet", "--cleanup=whitespace", "--file=-"]),
                text,
            );
            let on = c.branch.as_deref().unwrap_or("a detached HEAD");
            Ok(Plan::new(
                "Commit",
                format!("Commit {} to {on}.", plural(staged, "staged file")),
                [step],
            ))
        }
        Operation::Amend(text) => {
            let id = head(c)?;
            if staged == 0 && text.is_none() {
                return Err(Error::refused(
                    "Stage something first, or write a new message.",
                ));
            }
            let args = ["commit", "--quiet", "--amend", "--cleanup=whitespace"];
            let step = match text {
                Some(text) => with_input(
                    network(args.into_iter().chain(["--file=-"])),
                    message(text)?,
                ),
                None => network(args.into_iter().chain(["--no-edit"])),
            };
            Ok(Plan::new(
                "Amend commit",
                format!(
                    "Replace commit {} {} {}. The old one stays in Git's reflog.{warning}",
                    short(id),
                    if staged == 0 {
                        "without changing its files and".into()
                    } else {
                        format!("and add {}", plural(staged, "staged file"))
                    },
                    if text.is_some() {
                        "with the new message"
                    } else {
                        "with the same message"
                    },
                ),
                [step],
            )
            .risk(Risk::Removes))
        }
        _ => {
            let id = head(c)?;
            branch(c)?;
            let parent = commit_id(root, "HEAD^1")
                .map_err(|_| Error::refused("The first commit cannot be undone."))?;
            if commit_id(root, "HEAD^2").is_ok() {
                return Err(Error::refused(
                    "The last commit is a merge. Revert it instead.",
                ));
            }
            Ok(Plan::new(
                "Undo last commit",
                format!(
                    "Take back commit {} and leave its changes staged. No file changes.{warning}",
                    short(id)
                ),
                [git(["reset", "--quiet", "--soft", &parent])],
            )
            .risk(Risk::Removes))
        }
    }
}

pub(super) fn files(root: &Path, c: &Catalog, operation: &Operation) -> Result<Plan, Error> {
    let kept = "A copy is kept under Recovery.";
    match operation {
        Operation::Discard(path) => {
            let entry = entries(root, None)?
                .into_iter()
                .find(|e| e.path == *path)
                .ok_or(Error::Stale)?;
            if entry.worktree == Some(crate::ChangeKind::Untracked) {
                return Err(Error::refused(
                    "Git does not track this file. Move it to the Trash instead.",
                ));
            }
            if entry.is_conflicted() {
                return Err(Error::refused("Resolve the conflict in this file instead."));
            }
            if entry.worktree.is_none() {
                return Err(Error::refused("This file has no unstaged changes."));
            }
            unblocked(root, path)?;
            Ok(Plan::new(
                "Discard changes",
                format!(
                    "Return {path} to its {} version. {kept}",
                    if entry.staged.is_some() {
                        "staged"
                    } else {
                        "committed"
                    }
                ),
                [
                    Step::Keep(Kept::Files {
                        reason: format!("Discarded changes in {path}"),
                        paths: vec![path.clone()],
                    }),
                    Step::Discard {
                        path: path.clone(),
                        expected: guard::disk_id(&root.join(path))?,
                        patch: None,
                    },
                ],
            )
            .risk(Risk::Removes))
        }
        Operation::DiscardHunk(diff, hunk) => {
            if patch::recheck(root, diff)? != crate::Comparison::Worktree
                || diff.change == Some(crate::ChangeKind::Untracked)
            {
                return Err(Error::Invalid);
            }
            let (args, input) = patch::hunk_patch(diff, *hunk, Apply::FromWorktree)?;
            let path = &diff.path;
            Ok(Plan::new(
                "Discard hunk",
                format!("Remove this hunk from {path} on disk. {kept}"),
                [
                    Step::Keep(Kept::Files {
                        reason: format!("Discarded hunk in {path}"),
                        paths: vec![path.clone()],
                    }),
                    Step::Discard {
                        path: path.clone(),
                        expected: guard::disk_id(&root.join(path))?,
                        patch: Some((args.into_iter().map(String::from).collect(), input)),
                    },
                ],
            )
            .risk(Risk::Removes))
        }
        Operation::ApplyPatch { patch, stage } => {
            idle(c)?;
            let base = |last: &[&'static str]| {
                let mut args = vec!["apply", "--whitespace=nowarn"];
                if *stage {
                    args.push("--index");
                }
                args.extend(last);
                args
            };
            // --check --index can actually check out missing files. Check both
            // sides separately. The index check also requires every source
            // (including a rename source omitted by numstat) to be tracked.
            let check = |args: &[&str]| process::write(root, args, patch, None);
            check(&["apply", "--check", "--whitespace=nowarn", "-"])?;
            check(&["apply", "--cached", "--check", "--whitespace=nowarn", "-"])?;
            let listed = check(&["apply", "--numstat", "-z", "-"])?;
            let names: Vec<String> = fields(&listed)
                .filter_map(|f| f.splitn(3, |&b| b == b'\t').nth(2).map(crate::path::escape))
                .collect();
            if names.is_empty() {
                return Err(Error::refused("This patch changes no files."));
            }
            let mut details = format!(
                "Change {}{}:\n",
                plural(names.len() as u64, "file"),
                if *stage { " and stage the result" } else { "" }
            );
            for name in names.iter().take(20) {
                details.push_str(&format!("\n- {name}"));
            }
            if names.len() > 20 {
                details.push_str(&format!("\n- and {} more", names.len() - 20));
            }
            // Numstat reports only the destination of a rename. Include
            // Git's quoted summary for deletes, copies and old names.
            let summary = check(&["apply", "--summary", "-"])?;
            for line in summary
                .split(|b| *b == b'\n')
                .filter(|line| !line.is_empty())
                .take(20)
            {
                details.push_str(&format!("\n{}", crate::path::escape(line)));
            }
            let mut steps = Vec::new();
            details.push_str("\nA patch can replace, rename or delete files.");
            if !c.tracked_clean {
                details.push_str(" Tracked edits are kept in Recovery.");
                steps.push(Step::Keep(Kept::Everything {
                    reason: "Before applying a patch".into(),
                }));
            }
            steps.push(with_input(git(base(&["-"])), patch.clone()));
            Ok(Plan::new("Apply patch", details, steps).risk(Risk::Removes))
        }
        _ => Err(Error::Invalid),
    }
}

pub(super) fn stash(root: &Path, c: &Catalog, operation: &Operation) -> Result<Plan, Error> {
    // Git cannot compare-and-delete a single entry in a longer reflog.
    if c.stashes.len() > 1 && matches!(operation, Operation::StashDrop(_) | Operation::StashPop(_))
    {
        return Err(Error::refused(
            "Git cannot safely remove one of several stashes while another writer may move the list. Use Apply to keep the entries.",
        ));
    }
    match operation {
        Operation::StashSave {
            message: text,
            untracked,
        } => {
            idle(c)?;
            head(c)?;
            if c.tracked_clean && (!untracked || c.clean) {
                return Err(Error::refused("There are no changes to stash."));
            }
            undeleted(root)?;
            let mut args = vec!["stash".to_owned(), "push".into(), "--quiet".into()];
            if *untracked {
                args.push("--include-untracked".into());
            }
            if let Some(text) = text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                args.push(format!("--message={}", message(text)?.replace('\n', " ")));
            }
            let what = if *untracked {
                "all changes and untracked files"
            } else {
                "changes of tracked files"
            };
            let rest = if *untracked { "Ignored" } else { "Untracked" };
            Ok(Plan::new(
                "Stash changes",
                format!("Save {what} and remove them from the worktree. {rest} files stay."),
                [git(args)],
            )
            .guard(if *untracked {
                guard::other_files(root, false)?.1
            } else {
                Vec::new()
            }))
        }
        Operation::StashApply(s) | Operation::StashPop(s) => {
            known_stash(c, s)?;
            clean(c)?;
            let pop = matches!(operation, Operation::StashPop(_));
            incoming_stash(root, &s.id)?;
            let note = if pop {
                "Remove the stash once it applied without conflicts."
            } else {
                "Keep the stash."
            };
            let mut steps = vec![git(["stash", "apply", "--index", &s.id])];
            if pop {
                steps.push(Step::DropStash(c.stashes.clone()));
            }
            Ok(Plan::new(
                if pop { "Pop stash" } else { "Apply stash" },
                format!("Bring back {} ({}). {note}", s.summary, s.selector),
                steps,
            ))
        }
        Operation::StashDrop(s) => {
            known_stash(c, s)?;
            Ok(Plan::new(
                "Drop stash",
                format!(
                    "Remove {} ({}) from the list. A copy is kept under Recovery.",
                    s.summary, s.selector
                ),
                [
                    Step::Keep(Kept::Commit {
                        id: s.id.clone(),
                        kind: "changes".into(),
                        reason: "Dropped stash".into(),
                    }),
                    Step::DropStash(c.stashes.clone()),
                ],
            )
            .risk(Risk::Removes))
        }
        _ => Err(Error::Invalid),
    }
}

pub(super) fn recovery(root: &Path, c: &Catalog, operation: &Operation) -> Result<Plan, Error> {
    let (Operation::Restore(kept) | Operation::Forget(kept)) = operation else {
        return Err(Error::Invalid);
    };
    if !c.recoveries.contains(kept) {
        return Err(Error::Stale);
    }
    if matches!(operation, Operation::Forget(_)) {
        return Ok(Plan::new(
            "Delete kept copy",
            format!("Delete this copy for good: {}.", kept.reason),
            [git(["update-ref", "-d", &kept.reference, &kept.id])],
        )
        .risk(Risk::Permanent));
    }
    match &kept.kind {
        RecoveryKind::Branch(name) => {
            check_name(name)?;
            if local_branch(root, name).is_ok() {
                return Err(Error::refused(format!(
                    "{name} already exists. Rename it first."
                )));
            }
            Ok(Plan::new(
                "Restore branch",
                format!("Create {name} again at {}.", short(&kept.id)),
                [git(["branch", "--no-track", "--", name, &kept.id])],
            ))
        }
        RecoveryKind::Changes => {
            idle(c)?;
            incoming_stash(root, &kept.id)?;
            Ok(Plan::new(
                "Restore changes",
                format!(
                    "Apply this copy to your files: {}. Git refuses if it would overwrite other edits. The copy stays.",
                    kept.reason
                ),
                [git(["stash", "apply", &kept.id])],
            ))
        }
    }
}

/// Files a stash would create, including the untracked ones saved with it.
fn incoming_stash(root: &Path, id: &str) -> Result<(), Error> {
    let base = commit_id(root, &format!("{id}^1"))?;
    protect(root, &[&added(&base, id)])?;
    if let Ok(untracked) = commit_id(root, &format!("{id}^3")) {
        protect(
            root,
            &[&[
                "ls-tree",
                "-r",
                "-z",
                "--name-only",
                "--full-tree",
                &untracked,
            ]],
        )?;
    }
    Ok(())
}
