# bd-git · 0.5.0-dev

Synweft consumes the read-only summary at startup. The synthetic Git fixture checks unborn and detached HEAD, untracked content, overlapping staged and unstaged changes and unchanged index bytes. Refresh, edits to Git state and remote workflows remain open.

Run `cargo test --locked --test worktree` and `./scripts/check`. Follow [the next experiment](ROADMAP.md).

## 2026-12-28 comparison and selected-path audit

Unstaged comparisons use the real index (a staged deletion is not silently
replaced with HEAD). Missing paths remain empty sides; linked, non-regular,
over-limit, unreadable or stale disk content and failed HEAD/index/object reads
return Status instead of fabricated deletions. Commit traversal returns Status
rather than silently dropping files beyond the bounded tree. Selected-path
Git operations use literal pathspecs. Synthetic tests verify deletion versus
unavailable content, ancestor symlink refusal, stale stage rejection, corrupt
index handling, large tree refusal and exact glob-looking filenames. The read
checks assume a trusted local worktree, not a hostile concurrent filesystem.

## Reviewed Git workflows
The workflow module separates bounded local Git queries, state guards and
typed reviewed mutations. Remote names, tracking branches and current
divergence are read without fetching. Explicit plans cover fetch, push,
fast-forward-only pull, merge/rebase with local or cached upstream branches,
tracking branch creation, merged branch deletion, amend, cherry-pick, revert,
stash inspect/apply/pop/drop/save, local tags, conflict-side restore and
continue/abort/skip. An exact remote lease is required for the separate
rewrite operation; normal push never forces. Plans bind their resolved ref,
index and worktree review; changed input/remote configuration refuses action.
Git's own normal auth, output and hooks still apply in the trusted worktree.

Real tests used two disposable worktrees and a local bare repository, including
non-fast-forward push/pull refusal, stale lease refusal, merge and rebase
conflicts, editor-path link refusal, and hunk stage/unstage with the worktree
unchanged. The read cap is 8 MiB per query. The guard is not an atomic lock
against concurrent Git processes. No real remote was contacted in tests.
