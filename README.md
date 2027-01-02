# bd-git

<img align="right" src="assets/repo-mark.svg" alt="Branching version history" width="96" height="96">

Inspect an explicit, trusted Git worktree from a Rust application. Development version 0.6.1.

Part of the [Baby Dragon](https://github.com/vesper-dynamics/baby-dragon) Rust project family.

`bd_git::inspect(root, commit_limit)` returns one `Snapshot` with the status, changed files, local branches and up to `commit_limit` recent commits. Its `status` holds the branch display name, full HEAD object ID and two counts at the time of inspection. An unborn branch has no object ID. Detached HEAD has no branch name. The same path may contribute to both counts.

| Field | Comparison |
| --- | --- |
| staged | HEAD to index |
| worktree | Index to disk, including untracked files |

`diff_file(root, path, comparison, context)` reads one file's changes for either `Comparison::Staged` or `Comparison::Worktree`. The returned `FileDiff` carries its context and a worktree `Fingerprint`, so `stage_hunk` and `unstage_hunk` can recheck it and return `Error::Stale` if the file changed.

`report::status` and `report::diff` return the text that Git itself prints, for a reader that expects it. They accept any directory inside a worktree, apply the person's Git configuration, and stop the process on a timeout or cancellation. They are all that remains without the default `repository` feature, which brings in gix.

Pass the worktree root to the typed reads. An invalid path, bare repository or failed comparison returns an error. The branch label is lossy display text. Keep identity and action targets separate. Reads are synchronous and can race with external changes. Refresh before any decision about repository state.

[gitoxide](https://docs.rs/gix/0.91.0/gix/) supplies the implementation via gix 0.91 with status and both object hash features. Its manifest offers MIT or Apache-2.0. The adapter opens with isolated settings and requests untracked files explicitly. See [trusted inputs](SECURITY.md).

Run `./scripts/check` with Rust 1.100.1 and Git on Linux. The [worktree fixture](tests/worktree.rs) uses a disposable home. See [review design](docs/review.md) for the intended GUI and terminal contracts.

## Reviewed Git actions

`workflow::catalog(root)` reads local tracking, remote names, cached
divergence, stashes, tags and unresolved integration state. No network
operation occurs until a client explicitly reviews and executes a typed
`workflow::Operation` via `workflow::prepare`. Remote sync, branch
integration, stash changes, amend/cherry-pick/revert, local tags and conflict
recovery use Git's normal executable with literal arguments. The review
rechecks resolved refs and the relevant repository snapshot immediately
before execution; an exact-lease history rewrite is separate from push.
The client releases its terminal lease before executing Git, so normal
authentication and progress remain available. See [security](SECURITY.md)
and [real disposable workflow tests](tests/workflow.rs).
