# bd-git

<img align="right" src="assets/repo-mark.svg" alt="Branching version history" width="96" height="96">

Inspect an explicit, trusted Git worktree from a Rust application. Development version 0.5.0-dev.

Part of the [Baby Dragon](https://github.com/vesper-dynamics/baby-dragon) Rust project family.

`bd_git::inspect(root)` returns the branch display name, full HEAD object ID and two counts at the time of inspection. An unborn branch has no object ID. Detached HEAD has no branch name. The same path may contribute to both counts.

| Field | Comparison |
| --- | --- |
| staged | HEAD to index |
| worktree | Index to disk, including untracked files |

Pass the worktree root. An invalid path, bare repository or failed comparison returns an error. The branch label is lossy display text. Keep identity and action targets separate. Reads are synchronous and can race with external changes. Refresh before any decision about repository state.

[gitoxide](https://docs.rs/gix/0.91.0/gix/) supplies the implementation via gix 0.91 with status and both object hash features. Its manifest offers MIT or Apache-2.0. The adapter opens with isolated settings and requests untracked files explicitly. See [trusted inputs](SECURITY.md).

Run `./scripts/check` with Rust 1.100.1 and Git on Linux. The [worktree fixture](tests/worktree.rs) uses a disposable home. See [review design](docs/review.md) for the intended GUI and terminal contracts.
