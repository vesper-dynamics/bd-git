# bd-git

<img align="right" src="assets/repo-mark.svg" alt="Branching version history" width="96" height="96">

Git for Baby Dragon applications. It owns every Git command; [Spool](https://github.com/vesper-dynamics/spool) in the terminal and [bd-vcs](https://github.com/vesper-dynamics/bd-vcs) on the desktop draw what it returns. Development version 0.7.1.

Part of the [Baby Dragon](https://github.com/vesper-dynamics/baby-dragon) Rust project family.

[Git](https://git-scm.com/) supplies exact status, patches, history and command
execution; [Gitoxide](https://github.com/GitoxideLabs/gitoxide) (`gix`) opens and
identifies repositories. bd-git implements the shared token-aware inline diff
view, reviewed operations and recovery checks.

## Reading

| Function | Result |
| --- | --- |
| `discover(path)` | The worktree that contains a file or folder |
| `inspect(root, limit)` | Changed files, branches and the latest commits |
| `workflow::catalog(root)` | Remotes, stashes, tags, worktrees, conflicts, kept work and the operation in progress |
| `history(root, &options)` | Commits of any reference or file, page by page |
| `diff_file`, `diff_commit`, `diff_stash` | Token-level changes with Git's exact bytes behind each hunk |
| `conflict(root, &path)` | Both sides, their base and the file on disk |
| `names::head(path)`, `names::references(path)` | The branch and reference names for a shell prompt, without starting Git |

Reads never fetch and never write, not even Git's index. A failed read is an error, never a partial result. Paths are `RepoPath`: the exact bytes Git uses, shown with escapes when a name contains controls or is not UTF-8.

## Changing

`stage`, `unstage` and their hunk and all-files forms act at once. Everything else is an `Operation` with a review:

```rust
use bd_git::{Execution, Prompts, workflow::{Operation, PullMode, prepare}};
let review = prepare("/trusted/project".as_ref(), Operation::Pull(PullMode::Rebase))?;
println!("{}\n{}", review.title(), review.details());
// After the person agrees:
review.execute(&mut Execution::new(Prompts::Terminal))?;
```

For commit and amend forms, use `snapshot.commit_base.prepare(root, operation)` from the displayed snapshot. A changed branch, parent or staged entry requires a fresh look. Git commits from a private index copy. Check HEAD and the index before retrying if the outcome could not be verified.

`execute` checks reviewed inputs again after saving work and before running Git. A changed input can return `Error::Stale` even if a recovery copy was already made. Keep other writers paused. Git cannot lock files, linked worktrees, config and refs as one transaction. `Execution` passes Git's output on, decides how Git may ask for a password, and can stop steps that talk to a remote or make a commit. Steps that change files always finish.

`init` and `clone` make repositories. `export` returns a patch and `Operation::ApplyPatch` applies one.

`actions::actions` lists what a person can do with a file, branch, commit or any other target, with labels and forms. Clients show this list, so they offer the same things.

## Keeping work

- Before an operation removes edits, a staged version, a conflict resolution, a stash or unmerged commits, it keeps a copy under `refs/bd-git/recovery/`. If that fails, nothing is removed. `Catalog::recoveries` lists the copies, and `Operation::Restore` and `Operation::Forget` bring them back or delete them.
- An operation that would replace an untracked or ignored file is refused. Git alone overwrites ignored files silently.
- Patches require confirmation and must pass separate disk and index checks. Recovery refuses edits that Git would store with different bytes. Discard needs a filesystem that can exchange the file with a temporary entry under the Git directory.
- With several stashes, use Apply. Drop and Pop are refused because another writer can change a reflog position. Forced branch deletion checks the expected tip and retains branch settings.
- There is no hard reset and no unconditional force push.

The copies stay until someone deletes them. `git log --all` shows them and `git push --mirror` sends them.

## Limits

Reordering commits in a rebase, submodule management, LFS and setting up signing are left to Git. Repositories with reftable storage are refused with an explanation. A patch over 8 MiB is reported as too long to show.

Without the default `repository` feature, `names` reads branch and reference names
without starting Git, and `report` returns Git status and diff text. Neither
requires gix.

Run `./scripts/check` with Rust 1.100.1 and Git on Linux. See [trust boundary](SECURITY.md) and [review design](docs/review.md).
