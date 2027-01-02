//! Explicit reviewed Git workflows. No network or mutation occurs while
//! discovering or preparing actions.
mod commit;
mod discard;
mod guard;
mod operation;
mod plan;
mod remove;
mod state;

use crate::{
    Error, Execution, RepoPath,
    process::{Run, run},
    recovery::{self, Scope},
    repository::{commit_id, open_trusted},
};
use guard::{protect_from, state_guard};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

pub use crate::recovery::{Recovery, RecoveryKind};
pub use operation::{ConflictSide, Operation, PullMode};
pub use state::{Catalog, Integration, Stash, Upstream, Worktree, catalog, remote_url};

/// What a person should weigh before confirming.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    /// Nothing is removed.
    Ordinary,
    /// Removes work here. A copy is kept as a [`Recovery`], or the work stays
    /// reachable in Git.
    Removes,
    /// Cannot be taken back from this computer: history or a tag is replaced
    /// on a remote, or files or a kept copy are deleted for good.
    Permanent,
}

/// One part of a prepared operation. Its arguments can contain a password, so
/// it cannot be printed.
#[derive(Clone, PartialEq, Eq)]
enum Step {
    /// Keep a copy of work. Later steps do not run if this fails.
    Keep(Kept),
    DropStash(Vec<Stash>),
    Discard {
        path: RepoPath,
        expected: Option<u64>,
        patch: Option<(Vec<String>, Vec<u8>)>,
    },
    Git {
        args: Vec<OsString>,
        input: Option<Vec<u8>>,
        cancellable: bool,
    },
    /// Join the upstream that the fetch before this step just read.
    Join(PullMode, Upstream, String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kept {
    Files {
        reason: String,
        paths: Vec<RepoPath>,
    },
    Everything {
        reason: String,
    },
    Commit {
        id: String,
        kind: String,
        reason: String,
    },
}

/// A prepared operation is immutable outside this module. Its exact command
/// and state are revalidated immediately before use. This is a trusted-worktree
/// accidental-change guard, not an atomic lock against concurrent Git commands.
#[derive(Clone, PartialEq, Eq)]
pub struct Review {
    root: PathBuf,
    operation: Operation,
    steps: Vec<Step>,
    title: String,
    details: String,
    risk: Risk,
    /// The repository as it was reviewed.
    state: Vec<u64>,
    base: crate::CommitBase,
    /// Further facts this operation depends on.
    guard: Vec<u64>,
}

impl std::fmt::Debug for Review {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Review")
            .field("operation", &self.operation)
            .field("details", &self.details)
            .field("risk", &self.risk)
            .finish_non_exhaustive()
    }
}

impl Review {
    /// Short description for a confirmation dialog.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// User-facing consequence and exact target. Addresses hide passwords.
    pub fn details(&self) -> &str {
        &self.details
    }

    /// Original reviewed operation.
    pub fn operation(&self) -> &Operation {
        &self.operation
    }

    /// How much is at stake.
    pub fn risk(&self) -> Risk {
        self.risk
    }

    /// Execute only if the same reviewed operation and state still match.
    ///
    /// - [`Error::Stale`]: inputs changed. A recovery copy may have been made.
    /// - [`Error::Stopped`]: conflicts need attention. Read the catalog.
    /// - [`Error::Cancelled`]: a cancellable step was stopped. Steps that
    ///   change files always finish.
    ///
    /// Read the repository again after any result.
    pub fn execute(&self, execution: &mut Execution<'_>) -> Result<(), Error> {
        execution.check()?;
        // Recovery itself may take time. Check again after it and after
        // the last caller callback, before handing control to Git.
        if matches!(self.steps.first(), Some(Step::Keep(_))) {
            self.recheck()?;
        }
        for step in &self.steps {
            if matches!(step, Step::Git { .. } | Step::Discard { .. }) {
                execution.check()?;
                self.recheck()?;
            }
            self.perform(step, execution)
                .map_err(|error| self.explain(error))?;
        }
        Ok(())
    }

    fn recheck(&self) -> Result<(), Error> {
        let now = prepare(&self.root, self.operation.clone()).map_err(|_| Error::Stale)?;
        if now != *self {
            return Err(Error::Stale);
        }
        Ok(())
    }

    fn perform(&self, step: &Step, execution: &mut Execution<'_>) -> Result<(), Error> {
        let root = &self.root;
        match step {
            Step::Git {
                args,
                input,
                cancellable,
            } => {
                let step = Run {
                    args,
                    input: input.as_deref(),
                    cancellable: *cancellable,
                    index: None,
                };
                if matches!(self.operation, Operation::Commit(_) | Operation::Amend(_)) {
                    return self.commit(step, execution);
                }
                if let Operation::DeleteBranch {
                    name,
                    unmerged: true,
                } = &self.operation
                {
                    self.check_unused(name)?;
                }
                run(root, &step, execution)
            }
            Step::Discard {
                path,
                expected,
                patch,
            } => self.discard(path, *expected, patch.as_ref()),
            Step::DropStash(before) => self.drop_stash(before, execution),
            Step::Keep(Kept::Files { reason, paths }) => {
                recovery::save(root, reason, Scope::Disk(paths)).map(drop)
            }
            Step::Keep(Kept::Everything { reason }) => {
                recovery::save(root, reason, Scope::All).map(drop)
            }
            Step::Keep(Kept::Commit { id, kind, reason }) => recovery::keep(root, id, kind, reason),
            Step::Join(mode, upstream, tracking) => self.join(*mode, upstream, tracking, execution),
        }
    }

    /// A fetch can take long, so the worktree is compared again before joining.
    fn join(
        &self,
        mode: PullMode,
        upstream: &Upstream,
        tracking: &str,
        execution: &mut Execution<'_>,
    ) -> Result<(), Error> {
        let partial = |reason: &str| Error::Command(format!("The fetch is complete, but {reason}"));
        execution
            .check()
            .map_err(|_| partial("the join was cancelled."))?;
        let now = catalog(&self.root)?;
        let (_, repo) = open_trusted(&self.root)?;
        let index = crate::process::fingerprint(&self.root, &["ls-files", "--stage", "-z"])?;
        if state_guard(&self.root, repo.git_dir(), &now, index)? != self.state {
            return Err(partial(
                "your files changed meanwhile, so the branch was left alone.",
            ));
        }
        if now.upstream.as_ref() != Some(upstream)
            || guard::remote_guard(&self.root, &upstream.remote)? != self.guard
            || guard::tracking(&self.root)? != tracking
        {
            return Err(partial("the upstream changed. The branch was left alone."));
        }
        let target = commit_id(&self.root, tracking)?;
        let head = guard::head(&now)?;
        let ahead = guard::count(&self.root, &format!("{target}..{head}"))?;
        let behind = guard::count(&self.root, &format!("{head}..{target}"))?;
        if behind == 0 {
            return Ok(());
        }
        if ahead > 0 && mode == PullMode::FastForward {
            return Err(partial(
                "your branch has commits of its own. Merge or rebase instead.",
            ));
        }
        let steps = match mode {
            PullMode::Rebase if ahead > 0 => plan::rebase(&self.root, &target),
            _ => protect_from(&self.root, &target).map(|()| {
                let label = now
                    .upstream
                    .as_ref()
                    .map(Upstream::label)
                    .unwrap_or_default();
                plan::merge(
                    &target,
                    &format!("Merge remote-tracking branch '{label}'"),
                    mode == PullMode::FastForward,
                )
            }),
        };
        let step = steps.map_err(|error| partial(&error.to_string()))?;
        self.perform(&step, execution)
    }

    /// Tell an operation that waits for a decision from one that failed.
    fn explain(&self, error: Error) -> Error {
        let waits = !matches!(
            self.operation,
            Operation::Abort | Operation::Resolve { .. } | Operation::MarkResolved { .. }
        );
        match error {
            Error::Command(text)
                if waits
                    && catalog(&self.root)
                        .is_ok_and(|c| c.integration.is_some() || !c.conflicts.is_empty()) =>
            {
                Error::Stopped(text)
            }
            other => other,
        }
    }
}

/// Prepare an explicit operation and resolve the target without mutating
/// anything. Operations that replace files require clean tracked files and
/// refuse to overwrite untracked or ignored ones. Unconditional force and hard
/// reset are never generated.
pub fn prepare(root: &Path, operation: Operation) -> Result<Review, Error> {
    let (root, repo) = open_trusted(root)?;
    let c = catalog(&root)?;
    let index = crate::process::fingerprint(&root, &["ls-files", "--stage", "-z"])?;
    let state = state_guard(&root, repo.git_dir(), &c, index)?;
    let base = crate::CommitBase {
        branch: c.branch.clone(),
        head: c.head.clone(),
        entries: index,
    };
    let mut plan = plan::plan(&root, &c, &operation)?;
    if matches!(
        operation,
        Operation::WorktreeRemove(_)
            | Operation::Abort
            | Operation::ApplyPatch { .. }
            | Operation::StashSave { .. }
            | Operation::DeleteBranch { .. }
    ) {
        plan.details.push_str("\n\nPause other writers until this finishes. Git cannot protect against every change during this step.");
    }
    Ok(Review {
        root,
        operation,
        steps: plan.steps,
        title: plan.title.into(),
        details: plan.details,
        risk: plan.risk,
        state,
        base,
        guard: plan.guard,
    })
}
