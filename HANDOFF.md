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
