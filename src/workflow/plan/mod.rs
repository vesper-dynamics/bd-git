//! Turn one operation into checked steps and words for its review.
use super::{
    Catalog, ConflictSide, Kept, Operation, PullMode, RecoveryKind, Risk, Step, Upstream,
    guard::{
        self, added, branch, clean, count, hash, head, idle, known_remote, known_stash, protect,
        protect_from, refuse_lost, remote_guard,
    },
};
use crate::{
    Error, RepoPath,
    conflict::{self, conflict},
    patch::{self, Apply},
    process::{self, fields, one},
    refs::check_name,
    repository::{commit_id, exact_commit, short},
    status::entries,
};
use std::{ffi::OsString, path::Path};

mod branches;
mod changes;
mod conflicts;
mod remote;

const MESSAGE_LIMIT: usize = 64 * 1024;

pub(super) struct Plan {
    pub steps: Vec<Step>,
    pub title: &'static str,
    pub details: String,
    pub risk: Risk,
    pub guard: Vec<u64>,
}

impl Plan {
    fn new(title: &'static str, details: impl Into<String>, steps: impl Into<Vec<Step>>) -> Self {
        Self {
            steps: steps.into(),
            title,
            details: details.into(),
            risk: Risk::Ordinary,
            guard: Vec::new(),
        }
    }

    fn risk(mut self, risk: Risk) -> Self {
        self.risk = risk;
        self
    }

    fn guard(mut self, values: impl IntoIterator<Item = u64>) -> Self {
        self.guard.extend(values);
        self
    }
}

/// A local step that changes files or references and always finishes.
fn git<A: Into<OsString>>(args: impl IntoIterator<Item = A>) -> Step {
    Step::Git {
        args: args.into_iter().map(Into::into).collect(),
        input: None,
        cancellable: false,
    }
}

/// A step that only talks to a remote, or that Git can drop cleanly.
fn network<A: Into<OsString>>(args: impl IntoIterator<Item = A>) -> Step {
    match git(args) {
        Step::Git { args, input, .. } => Step::Git {
            args,
            input,
            cancellable: true,
        },
        other => other,
    }
}

fn with_input(step: Step, text: impl Into<Vec<u8>>) -> Step {
    match step {
        Step::Git {
            args, cancellable, ..
        } => Step::Git {
            args,
            input: Some(text.into()),
            cancellable,
        },
        other => other,
    }
}

fn with_path(args: &[&str], path: &Path) -> Step {
    let args = [process::LITERAL].into_iter().chain(args.iter().copied());
    git(args.map(OsString::from).chain([path.into()]))
}

fn message(text: &str) -> Result<&str, Error> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::refused("Write a message first."));
    }
    if text.len() > MESSAGE_LIMIT || text.contains('\0') {
        return Err(Error::refused("This message is too long."));
    }
    Ok(text)
}

fn plural(n: u64, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

fn local_branch(root: &Path, name: &str) -> Result<String, Error> {
    check_name(name)?;
    commit_id(root, &format!("refs/heads/{name}"))
        .map_err(|_| Error::refused(format!("There is no local branch named {name}.")))
}

pub(super) fn merge(id: &str, text: &str, forward: bool) -> Step {
    let mut args = vec!["merge", "--no-edit", "--no-autostash"];
    if forward {
        args.push("--ff-only");
    } else {
        args.extend(["-m", text]);
    }
    args.push(id);
    git(args)
}

/// Rebase replays own commits, so files they once added are checked as well.
pub(super) fn rebase(root: &Path, onto: &str) -> Result<Step, Error> {
    let range = format!("{onto}..HEAD");
    protect(
        root,
        &[
            &added("HEAD", onto),
            &[
                "log",
                "-z",
                "--format=",
                "--name-only",
                "--no-renames",
                "--diff-filter=A",
                &range,
            ],
        ],
    )?;
    Ok(git(["rebase", "--no-autostash", "--no-update-refs", onto]))
}

/// Keep `id` if nothing but `except` still reaches it.
fn orphan(
    root: &Path,
    id: &str,
    name: &str,
    except: Option<(&str, &str)>,
) -> Result<Vec<Step>, Error> {
    let mut args = vec![
        "rev-list".to_owned(),
        "--count".into(),
        id.into(),
        "--not".into(),
    ];
    for kind in ["--branches", "--tags", "--remotes"] {
        if let Some((_, skipped)) = except.filter(|(of, _)| *of == kind) {
            args.push(format!("--exclude={skipped}"));
        }
        args.push(kind.into());
    }
    if one(root, &args)? == "0" {
        return Ok(Vec::new());
    }
    Ok(vec![Step::Keep(Kept::Commit {
        id: id.into(),
        kind: format!("branch/{name}"),
        reason: format!("Kept commits of {name}"),
    })])
}

pub(super) fn plan(root: &Path, c: &Catalog, operation: &Operation) -> Result<Plan, Error> {
    use Operation as Op;
    match operation {
        Op::Commit(_) | Op::Amend(_) | Op::UndoCommit => changes::commit(root, c, operation),
        Op::Discard(_) | Op::DiscardHunk(..) | Op::ApplyPatch { .. } => {
            changes::files(root, c, operation)
        }
        Op::Fetch { .. } | Op::Push(_) | Op::ForcePushWithLease | Op::Pull(_) => {
            remote::sync(root, c, operation)
        }
        Op::Merge(_)
        | Op::Rebase(_)
        | Op::MergeUpstream
        | Op::RebaseUpstream
        | Op::CherryPick(_)
        | Op::Revert(_) => branches::integrate(root, c, operation),
        Op::SwitchBranch(_)
        | Op::SwitchCommit(_)
        | Op::CreateBranch { .. }
        | Op::TrackRemote(_)
        | Op::RenameBranch { .. }
        | Op::SetUpstream { .. }
        | Op::DeleteBranch { .. } => branches::branches(root, c, operation),
        Op::StashSave { .. } | Op::StashApply(_) | Op::StashPop(_) | Op::StashDrop(_) => {
            changes::stash(root, c, operation)
        }
        Op::TagCreate { .. }
        | Op::TagDelete(_)
        | Op::TagPush { .. }
        | Op::TagDeleteRemote { .. } => remote::tags(root, c, operation),
        Op::RemoteAdd { .. }
        | Op::RemoteRename { .. }
        | Op::RemoteSetUrl { .. }
        | Op::RemoteRemove(_) => remote::remotes(root, c, operation),
        Op::WorktreeAdd { .. }
        | Op::WorktreeRemove(_)
        | Op::WorktreeLock(_)
        | Op::WorktreeUnlock(_)
        | Op::WorktreePrune => branches::worktrees(root, c, operation),
        Op::Continue | Op::Abort | Op::Skip | Op::Resolve { .. } | Op::MarkResolved { .. } => {
            conflicts::conflicts(root, c, operation)
        }
        Op::Restore(_) | Op::Forget(_) => changes::recovery(root, c, operation),
    }
}

/// Returning to HEAD would overwrite a file whose deletion is staged but that
/// is still on disk.
fn undeleted(root: &Path) -> Result<(), Error> {
    protect(
        root,
        &[&[
            "diff",
            "--cached",
            "--name-only",
            "-z",
            "--no-renames",
            "--diff-filter=D",
        ]],
    )
}

/// Writing a tracked file would remove an untracked folder in its place.
fn unblocked(root: &Path, path: &RepoPath) -> Result<(), Error> {
    refuse_lost(root, &[path.clone()].into())
}

fn upstream(c: &Catalog) -> Result<&Upstream, Error> {
    c.upstream
        .as_ref()
        .ok_or_else(|| Error::refused("This branch does not follow a remote branch yet."))
}
