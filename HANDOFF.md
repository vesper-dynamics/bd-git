# bd-git · handoff

Updated 2027-01-02.

## True now

- Reads status, comparisons, history and divergence through gix without fetching.
- Reviewed plans cover everyday operations, from staging hunks to rebase and
  stash. Changed input refuses to run. Used by Spool, bd-vcs and Edit.
- `report` returns Git's own status and diff text. bd-agent's tools use it
  without the `repository` feature, so Weft does not depend on gix.

## Broken or untested

- Reads assume a trusted local worktree. The guard is not a lock against other Git processes.
- Real remotes and authentication are untested.

## Next

- Interactive rebase ordering and remote management, driven from Spool.
