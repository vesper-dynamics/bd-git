# bd-git · handoff

Updated 2026-12-31.

## True now

- Reads status, comparisons, history and divergence through gix without fetching.
- Reviewed plans cover everyday operations, from staging hunks to rebase and
  stash. Changed input refuses to run. Used by Spool, Synweft and Edit.

## Broken or untested

- Reads assume a trusted local worktree. The guard is not a lock against other Git processes.
- Real remotes and authentication are untested.

## Next

- Interactive rebase ordering and remote management, driven from Spool.
