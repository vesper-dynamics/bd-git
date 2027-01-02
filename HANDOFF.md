# bd-git · handoff

Updated 2027-01-02.

## True now

- Owns every Git command of Spool and bd-vcs. Git's porcelain formats supply
  status, patches and history; gix opens and identifies the repository.
- Clients submit commit and amend against the displayed `Snapshot::commit_base`.
  Git uses a private index. Verify HEAD and staged changes after uncertain results.
- Reviewed inputs are checked after Recovery and before execution. Discard
  examines the displaced entry. Restaging keeps the staged version. A lossy
  Recovery conversion stops the operation. Patch application requires review.
- [tests/preservation.rs](tests/preservation.rs) covers the b306667 audit,
  including execution barriers, a writer inside a commit hook, ignored files,
  abort, exact paths, custom markers, upstream changes and cancellation.
- `actions` decides what both clients offer.
- `names` gives Weft's prompt and completion the branch and references without gix
  or a Git process. It does not read the `reftable` format.
- [tests/safety.rs](tests/safety.rs) covers lost work, odd paths, line endings,
  concurrent edits and stops. [tests/setup.rs](tests/setup.rs) covers clone,
  worktrees, remotes and patches with local remotes.

## Broken or untested

- Pause other writers. Git cannot lock worktrees, config and references together.
  A writer with an open file descriptor can continue writing after a rename.
  Cross-device discard is refused. Forced branch deletion retains its config.
- Drop and Pop require a single stash for conditional ref deletion. Apply
  works by ID. The audit rerun excluded push tests and used local remotes.
- Sign-in was tested only against a stand-in local server. No real account,
  SSH agent or hosted remote was used.
- Filters such as LFS run as configured, but are not tested.

## Next

- Test unusual filter configurations and linked worktrees on separate mounts.
- Ordering commits in a rebase.
