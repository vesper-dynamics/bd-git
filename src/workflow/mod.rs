//! Explicit reviewed Git workflows. No network or mutation occurs while discovering or preparing actions.
mod git;
mod guard;
mod state;
use crate::{Error, open_trusted, validate_rel_path};
pub(crate) use git::command;
use git::{READ_LIMIT, commit_id, one, read, valid_oid};
use guard::{
    check_stash, checked_name, checked_remote, clean, guard_bytes, idle, remote_guard,
    require_branch, state_guard,
};
pub use state::{Catalog, Integration, Stash, Upstream, catalog};
use std::path::{Path, PathBuf};
/// Which index stage to restore into an unresolved path; stage 2/3 are literal
/// Git sides, whose human interpretation changes during a rebase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictSide {
    /// Index stage 2, Git "ours".
    Ours,
    /// Index stage 3, Git "theirs".
    Theirs,
}
/// Explicit user-selectable Git operation. No raw command or arbitrary refspec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    /// Fetch configured remote without pruning.
    Fetch(String),
    /// Push current branch to the named configured remote, never force.
    Push(String),
    /// Publish rewritten history only with an exact cached upstream lease.
    ForcePushWithLease,
    /// Pull the configured upstream, fast-forward only.
    Pull,
    /// Merge the selected local branch.
    Merge(String),
    /// Rebase current branch onto selected local branch.
    Rebase(String),
    /// Merge the cached configured upstream commit.
    MergeUpstream,
    /// Rebase current branch onto the cached configured upstream commit.
    RebaseUpstream,
    /// Create and switch to a local branch tracking a cached remote branch.
    TrackRemote(String),
    /// Create a new commit amending the current HEAD with the staged index.
    Amend,
    /// Cherry-pick an exact commit ID.
    CherryPick(String),
    /// Revert an exact commit ID.
    Revert(String),
    /// Delete a merged local branch (Git's non-force guard).
    DeleteBranch(String),
    /// Stash tracked index and worktree changes, not untracked files.
    StashSave,
    /// Apply and retain selected stash.
    StashApply(Stash),
    /// Apply and remove selected stash on success.
    StashPop(Stash),
    /// Remove selected stash.
    StashDrop(Stash),
    /// Create a lightweight tag at exact commit.
    TagCreate {
        /// New tag name.
        name: String,
        /// Exact commit ID.
        commit: String,
    },
    /// Delete a selected local tag (not a remote tag).
    TagDelete(String),
    /// Continue the current integration after staged conflict resolutions.
    Continue,
    /// Abort the current integration.
    Abort,
    /// Skip the current stopped rebase/cherry-pick/revert step.
    Skip,
    /// Restore one conflict side without staging it.
    Resolve {
        /// Repository-relative unmerged path.
        path: String,
        /// Exact index side to take.
        side: ConflictSide,
    },
}

/// A prepared operation is immutable outside this module. Its exact command
/// and state are revalidated immediately before use. This is a trusted-worktree
/// accidental-change guard, not an atomic lock against concurrent Git commands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    root: PathBuf,
    operation: Operation,
    args: Vec<String>,
    title: String,
    details: String,
    guard: Vec<u64>,
}
impl Review {
    /// Short description for a confirmation dialog.
    pub fn title(&self) -> &str {
        &self.title
    }
    /// User-facing consequence and exact target (no remote URL).
    pub fn details(&self) -> &str {
        &self.details
    }
    /// Original reviewed operation.
    pub fn operation(&self) -> &Operation {
        &self.operation
    }
    /// Execute only if the same reviewed operation and state still match.
    /// Standard terminal I/O is inherited deliberately so Git can authenticate,
    /// report progress and display errors after the caller releases raw mode.
    pub fn execute(&self) -> Result<(), Error> {
        if &prepare(&self.root, self.operation.clone()).map_err(|_| Error::Stale)? != self {
            return Err(Error::Stale);
        }
        let result = command(&self.root)
            .args(&self.args)
            .env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true")
            .env("GIT_MERGE_AUTOEDIT", "no")
            .status()
            .map_err(|_| Error::Command)?;
        if result.success() {
            Ok(())
        } else {
            Err(Error::Command)
        }
    }
}
/// Prepare an explicit operation and resolve the target without mutating
/// anything. Clean-worktree gates prevent integration or stash application
/// from consuming unrelated edits. Rewrites require an explicit exact-lease
/// operation; unconditional force and hard reset are never generated.
pub fn prepare(root: &Path, op: Operation) -> Result<Review, Error> {
    let (root, _) = open_trusted(root)?;
    let c = catalog(&root)?;
    let mut guard = state_guard(&root, &c)?;
    if c.integration.is_some() {
        let (_, repo) = open_trusted(&root)?;
        for marker in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "ORIG_HEAD",
            "rebase-merge/head-name",
            "rebase-merge/onto",
            "rebase-merge/orig-head",
            "rebase-merge/stopped-sha",
            "rebase-merge/msgnum",
            "rebase-apply/next",
        ] {
            let path = repo.git_dir().join(marker);
            match std::fs::metadata(&path) {
                Ok(meta) if meta.is_file() && meta.len() <= READ_LIMIT as u64 => guard.push(
                    guard_bytes(&std::fs::read(path).map_err(|_| Error::Status)?),
                ),
                Ok(_) => return Err(Error::Status),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => guard.push(0),
                Err(_) => return Err(Error::Status),
            }
        }
    }
    let mut args: Vec<String> = Vec::new();
    let (title, details) = match &op {
        Operation::Fetch(remote) => {
            checked_remote(&c, remote)?;
            guard.extend(remote_guard(&root, remote)?);
            args.extend(
                [
                    "fetch",
                    "--no-prune",
                    "--no-tags",
                    "--no-recurse-submodules",
                    remote,
                ]
                .map(str::to_owned),
            );
            (
                "Fetch",
                format!("Fetch updates from {remote}. No worktree changes."),
            )
        }
        Operation::Push(remote) => {
            idle(&c)?;
            checked_remote(&c, remote)?;
            let branch = require_branch(&c)?;
            checked_name(branch)?;
            let head = c.head.as_ref().ok_or(Error::Invalid)?;
            guard.extend(remote_guard(&root, remote)?);
            let remote_ref = c
                .upstream
                .as_ref()
                .filter(|u| u.remote == *remote)
                .map(|u| u.reference.clone())
                .unwrap_or_else(|| format!("refs/heads/{branch}"));
            checked_name(
                remote_ref
                    .strip_prefix("refs/heads/")
                    .ok_or(Error::Invalid)?,
            )?;
            let set_upstream = c.upstream.is_none();
            args.extend(["push", "--no-follow-tags", "--no-recurse-submodules"].map(str::to_owned));
            if set_upstream {
                args.push("--set-upstream".into());
            }
            args.extend([remote.clone(), format!("refs/heads/{branch}:{remote_ref}")]);
            (
                "Push",
                format!(
                    "Publish {branch} ({}) to {remote}/{}{}.",
                    &head[..7],
                    remote_ref.trim_start_matches("refs/heads/"),
                    if set_upstream {
                        " and set upstream"
                    } else {
                        ""
                    }
                ),
            )
        }
        Operation::ForcePushWithLease => {
            idle(&c)?;
            let u = c.upstream.as_ref().ok_or(Error::Invalid)?;
            checked_remote(&c, &u.remote)?;
            let branch = require_branch(&c)?;
            checked_name(branch)?;
            checked_name(
                u.reference
                    .strip_prefix("refs/heads/")
                    .ok_or(Error::Invalid)?,
            )?;
            if git::lines(&root, &["remote", "get-url", "--push", "--all", &u.remote])?.len() != 1 {
                return Err(Error::Invalid);
            }
            let expected = commit_id(&root, "@{upstream}")?;
            let head = c.head.as_ref().ok_or(Error::Invalid)?;
            guard.extend(remote_guard(&root, &u.remote)?);
            args.extend(["push", "--no-follow-tags", "--no-recurse-submodules"].map(str::to_owned));
            args.push(format!("--force-with-lease={}:{}", u.reference, expected));
            args.extend([
                u.remote.clone(),
                format!("refs/heads/{branch}:{}", u.reference),
            ]);
            (
                "Force push with lease",
                format!(
                    "REWRITE remote history: {}/{} to {}.\nExpected current remote commit: {}. Refused if the remote moved.",
                    u.remote,
                    u.reference.trim_start_matches("refs/heads/"),
                    head,
                    expected
                ),
            )
        }
        Operation::Pull => {
            clean(&c)?;
            let u = c.upstream.as_ref().ok_or(Error::Invalid)?;
            checked_remote(&c, &u.remote)?;
            checked_name(u.reference.trim_start_matches("refs/heads/"))?;
            guard.extend(remote_guard(&root, &u.remote)?);
            args.extend(
                [
                    "pull",
                    "--ff-only",
                    "--no-rebase",
                    "--no-autostash",
                    "--no-recurse-submodules",
                    &u.remote,
                    &u.reference,
                ]
                .map(str::to_owned),
            );
            (
                "Pull",
                format!(
                    "Fetch {}/{} and fast-forward {} only.",
                    u.remote,
                    u.reference.trim_start_matches("refs/heads/"),
                    require_branch(&c)?
                ),
            )
        }
        Operation::Merge(branch) | Operation::Rebase(branch) => {
            clean(&c)?;
            checked_name(branch)?;
            let current = require_branch(&c)?;
            if current == branch {
                return Err(Error::Invalid);
            }
            let id = commit_id(&root, &format!("refs/heads/{branch}"))?;
            let (title, detail) = if matches!(op, Operation::Merge(_)) {
                args.extend(["merge", "--no-edit", "--no-autostash", &id].map(str::to_owned));
                (
                    "Merge",
                    format!(
                        "Merge {branch} ({}) into {current}. Conflicts may require resolution.",
                        &id[..7]
                    ),
                )
            } else {
                args.extend(
                    ["rebase", "--no-autostash", "--no-update-refs", &id].map(str::to_owned),
                );
                (
                    "Rebase",
                    format!(
                        "Rebase {current} onto {branch} ({}). Rewrites local commits.",
                        &id[..7]
                    ),
                )
            };
            (title, detail)
        }
        Operation::MergeUpstream | Operation::RebaseUpstream => {
            clean(&c)?;
            let u = c.upstream.as_ref().ok_or(Error::Invalid)?;
            let current = require_branch(&c)?;
            let id = commit_id(&root, "@{upstream}")?;
            let label = format!(
                "{}/{}",
                u.remote,
                u.reference.trim_start_matches("refs/heads/")
            );
            if matches!(op, Operation::MergeUpstream) {
                args.extend(["merge", "--no-edit", "--no-autostash", &id].map(str::to_owned));
                (
                    "Merge upstream",
                    format!(
                        "Merge cached {label} ({}) into {current}. Fetch first for new updates.",
                        &id[..7]
                    ),
                )
            } else {
                args.extend(
                    ["rebase", "--no-autostash", "--no-update-refs", &id].map(str::to_owned),
                );
                (
                    "Rebase onto upstream",
                    format!(
                        "Rebase {current} onto cached {label} ({}). Rewrites local commits.",
                        &id[..7]
                    ),
                )
            }
        }
        Operation::TrackRemote(remote_branch) => {
            clean(&c)?;
            if !c.remote_branches.contains(remote_branch) {
                return Err(Error::Invalid);
            }
            let remote = c
                .remotes
                .iter()
                .filter(|r| {
                    remote_branch
                        .strip_prefix(r.as_str())
                        .is_some_and(|s| s.starts_with('/'))
                })
                .max_by_key(|r| r.len())
                .ok_or(Error::Invalid)?;
            checked_remote(&c, remote)?;
            let branch = remote_branch
                .strip_prefix(&format!("{remote}/"))
                .ok_or(Error::Invalid)?;
            checked_name(branch)?;
            let full = format!("refs/remotes/{remote_branch}");
            let id = commit_id(&root, &full)?;
            guard.push(guard_bytes(id.as_bytes()));
            args.extend(["switch", "--create", branch, "--track", &full].map(str::to_owned));
            (
                "Track remote branch",
                format!(
                    "Create local {branch} at {remote_branch} ({}) and switch. Existing branch names are refused.",
                    &id[..7]
                ),
            )
        }
        Operation::Amend => {
            idle(&c)?;
            let head = c.head.as_ref().ok_or(Error::Invalid)?;
            require_branch(&c)?;
            if read(&root, &["diff", "--cached", "--name-only", "-z"])?.is_empty() {
                return Err(Error::Invalid);
            }
            args.extend(["commit", "--amend", "--no-edit"].map(str::to_owned));
            (
                "Amend HEAD",
                format!(
                    "Replace commit {head} with its message unchanged and current staged changes. Rewrites history."
                ),
            )
        }
        Operation::CherryPick(id) | Operation::Revert(id) => {
            clean(&c)?;
            if !valid_oid(id) || commit_id(&root, id)? != *id {
                return Err(Error::Invalid);
            }
            let title = if matches!(op, Operation::CherryPick(_)) {
                "Cherry-pick"
            } else {
                "Revert"
            };
            if matches!(op, Operation::CherryPick(_)) {
                args.extend(["cherry-pick", id].map(str::to_owned));
            } else {
                args.extend(["revert", "--no-edit", id].map(str::to_owned));
            }
            (
                title,
                format!("{title} commit {id} onto {}.", require_branch(&c)?),
            )
        }
        Operation::DeleteBranch(branch) => {
            idle(&c)?;
            checked_name(branch)?;
            if c.branch.as_deref() == Some(branch) {
                return Err(Error::Invalid);
            }
            let id = commit_id(&root, &format!("refs/heads/{branch}"))?;
            guard.push(guard_bytes(id.as_bytes()));
            args.extend(["branch", "-d", "--", branch].map(str::to_owned));
            (
                "Delete merged branch",
                format!(
                    "Delete local {branch} ({}). Git refuses unmerged branches.",
                    &id[..7]
                ),
            )
        }
        Operation::StashSave => {
            idle(&c)?;
            if c.clean
                || c.head.is_none()
                || read(
                    &root,
                    &["status", "--porcelain=v1", "-z", "--untracked-files=no"],
                )?
                .is_empty()
            {
                return Err(Error::Invalid);
            }
            args.extend(["stash", "push", "-m", "Spool saved changes"].map(str::to_owned));
            ("Stash changes", "Save tracked and staged edits and remove them from the worktree. Untracked files stay.".into())
        }
        Operation::StashApply(s) | Operation::StashPop(s) | Operation::StashDrop(s) => {
            check_stash(&c, s)?;
            let (verb, title, note) = match op {
                Operation::StashApply(_) => ("apply", "Apply stash", "Keep stash after applying."),
                Operation::StashPop(_) => {
                    ("pop", "Pop stash", "Remove stash only on successful apply.")
                }
                _ => (
                    "drop",
                    "Drop stash",
                    "Remove this stash; no worktree change.",
                ),
            };
            if verb == "drop" {
                idle(&c)?;
            } else {
                clean(&c)?;
            }
            args.extend(["stash", verb].map(str::to_owned));
            if verb != "drop" {
                args.push("--index".into());
            }
            args.push(s.selector.clone());
            (title, format!("{} ({})\n{note}", s.selector, &s.id[..7]))
        }
        Operation::TagCreate { name, commit } => {
            idle(&c)?;
            checked_name(name)?;
            if c.tags.contains(name) || !valid_oid(commit) || commit_id(&root, commit)? != *commit {
                return Err(Error::Invalid);
            }
            args.extend(["tag", "--", name, commit].map(str::to_owned));
            ("Create local tag", format!("Create {name} at {commit}."))
        }
        Operation::TagDelete(name) => {
            idle(&c)?;
            checked_name(name)?;
            if !c.tags.contains(name) {
                return Err(Error::Invalid);
            }
            let id = one(
                &root,
                &[
                    "rev-parse",
                    "--verify",
                    "--end-of-options",
                    &format!("refs/tags/{name}"),
                ],
            )?;
            guard.push(guard_bytes(id.as_bytes()));
            args.extend(["tag", "-d", "--", name].map(str::to_owned));
            (
                "Delete local tag",
                format!("Delete {name} ({}). Remote tags are unchanged.", &id[..7]),
            )
        }
        Operation::Continue | Operation::Abort | Operation::Skip => {
            let integration = c.integration.ok_or(Error::Invalid)?;
            let abort = matches!(op, Operation::Abort);
            let skip = matches!(op, Operation::Skip);
            if skip && integration == Integration::Merge {
                return Err(Error::Invalid);
            }
            if !abort && !skip && !c.conflicts.is_empty() {
                return Err(Error::Invalid);
            }
            let verb = if abort {
                "--abort"
            } else if skip {
                "--skip"
            } else {
                "--continue"
            };
            args.extend([integration.name(), verb].map(str::to_owned));
            if abort {
                (
                    "Abort integration",
                    format!(
                        "Abort {}. Uncommitted conflict-resolution edits may be discarded.",
                        integration.name()
                    ),
                )
            } else if skip {
                (
                    "Skip integration step",
                    format!(
                        "Skip the current {} commit. Its changes and unresolved edits may be discarded.",
                        integration.name()
                    ),
                )
            } else {
                (
                    "Continue integration",
                    format!("Continue {} using the current index.", integration.name()),
                )
            }
        }
        Operation::Resolve { path, side } => {
            validate_rel_path(path)?;
            if !c.conflicts.contains(path) {
                return Err(Error::Invalid);
            }
            let flag = if *side == ConflictSide::Ours {
                "--ours"
            } else {
                "--theirs"
            };
            args.extend(["checkout", flag, "--", path].map(str::to_owned));
            (
                "Restore conflict side",
                format!(
                    "Replace {path} with {flag} (Git index side). This discards current edits for this path; review before staging."
                ),
            )
        }
    };
    Ok(Review {
        root,
        operation: op,
        args,
        title: title.into(),
        details,
        guard,
    })
}
