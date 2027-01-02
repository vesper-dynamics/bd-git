//! Identity and worktree checks for destructive reference operations.
use super::{Operation, Review, Stash, catalog, state};
use crate::{
    Error, Execution,
    process::{Run, run},
    repository::open_trusted,
};

impl Review {
    // update-ref compares the old tip but does not check attached worktrees.
    // Also refuse while a detached worktree could be replaying this branch.
    pub(super) fn check_unused(&self, name: &str) -> Result<(), Error> {
        for tree in catalog(&self.root)?.worktrees {
            if tree.branch.as_deref() == Some(name) {
                return Err(Error::Command(format!(
                    "{name} is checked out in a worktree."
                )));
            }
            if tree.branch.is_none() {
                let (_, repo) = open_trusted(&tree.path)?;
                let dir = repo.git_dir();
                if ["rebase-merge", "rebase-apply", "BISECT_START"]
                    .iter()
                    .any(|marker| dir.join(marker).try_exists().unwrap_or(true))
                {
                    return Err(Error::refused(
                        "Finish the other worktree's rebase or bisect first.",
                    ));
                }
            }
        }
        Ok(())
    }

    pub(super) fn drop_stash(
        &self,
        before: &[Stash],
        execution: &mut Execution<'_>,
    ) -> Result<(), Error> {
        let (wanted, applied) = match &self.operation {
            Operation::StashDrop(s) => (s, false),
            Operation::StashPop(s) => (s, true),
            _ => return Err(Error::Invalid),
        };
        if before.len() != 1 || before[0].id != wanted.id {
            return Err(Error::Stale);
        }
        let partial = |error| {
            if applied {
                Error::Command("Applied the stash, but could not confirm removal. Inspect the stash list before retrying.".into())
            } else {
                error
            }
        };
        execution.check().map_err(partial)?;
        if state::stashes(&self.root).map_err(partial)? != before {
            return Err(partial(Error::Stale));
        }
        let args = ["update-ref", "--no-deref", "-d", "refs/stash", &wanted.id]
            .map(std::ffi::OsString::from);
        run(
            &self.root,
            &Run {
                args: &args,
                index: None,
                input: None,
                cancellable: false,
            },
            execution,
        )
        .map_err(partial)?;
        if !state::stashes(&self.root).is_ok_and(|after| after.is_empty()) {
            return Err(Error::Command("Git removed the reviewed stash, but the resulting list could not be confirmed. Inspect the stash list.".into()));
        }
        Ok(())
    }
}
