# bd-git · handoff

Updated 2027-01-02.

## True now

- Owns every Git command of Spool and bd-vcs. Git's porcelain formats supply
  status, patches and history; gix opens and identifies the repository.
- Operations are reviewed, prepared again just before they run, and refused if
  anything changed. Work they remove is kept under `refs/bd-git/recovery/`.
- `actions` decides what both clients offer.
- `names` gives Weft's prompt and completion the branch and references without gix
  or a Git process. It does not read the `reftable` format.
- [tests/safety.rs](tests/safety.rs) covers lost work, odd paths, line endings,
  concurrent edits and stops. [tests/setup.rs](tests/setup.rs) covers clone,
  worktrees, remotes and patches with local remotes.

## Broken or untested

- The recheck is not a lock. Another Git process can act between it and the
  operation; Git's own locks and checks are then the protection.
- Sign-in was tested only against a stand-in local server. No real account,
  SSH agent or hosted remote was used.
- Filters such as LFS run as configured, but are not tested.

## Next

- An independent audit of the operations and of what recovery keeps.
- Ordering commits in a rebase.
