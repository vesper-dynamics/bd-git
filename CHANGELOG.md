# Changes

## 0.7.1 · Unreleased

- Add `names::head` and `names::references`: the branch and the reference names of a worktree from Git's own small files, for a prompt that cannot wait for a Git process. They need neither gix nor the `git` program.

## 0.7.0 · Unreleased

Everyday Git operations for both clients, exact paths, and protection for work that an operation removes.

- Add `discover`, `init`, `clone`, `history`, `conflict`, `diff_stash`, `export`, `stage_all`, `unstage_all`, `untracked_file` and `actions`.
- Add operations for commit, amend with a message, undo, discard, patches, pull by merge or rebase, branches, upstreams, stashes with untracked files, annotated and remote tags, remotes, worktrees and marking conflicts resolved.
- Keep removed work under `refs/bd-git/recovery/`, with operations to restore or delete it.
- Refuse to overwrite untracked and ignored files. Untracked files no longer block a merge, rebase or pull.
- Keep Ctrl+C and Ctrl+Z from interrupting a step that changes files in a shared terminal.
- Set `ASKPASS` for the program that answers sign-in questions.
- Add `Conflict::comparisons` and `DiffLine::ending`.
- Show mode changes, links, renames and conflicts, and list every file of a large commit.

Fixed: switching to a missing branch could replace a file of that name. Hunks with CRLF, without a final newline, in other encodings or of deleted files were staged wrongly or not at all. A hunk could be staged after the staged version changed. Global ignore rules were not applied.

| 0.6.1 | 0.7.0 |
| --- | --- |
| `path: &str` and `String` | `RepoPath` |
| `Error::Command` | `Error::Command(message)`, `Error::Refused(reason)`, `Error::Stopped(message)` |
| `review.execute()` | `review.execute(&mut Execution)` |
| `Operation::Pull`, `Amend`, `StashSave`, `Fetch(remote)`, `DeleteBranch(name)` | The same names with options |
| Git's output on the process's own streams | `Execution::with_output` |

## 0.6.1 · Unreleased

Add `report::status` and `report::diff`, which return Git's own text for a directory with byte, time and cancellation limits. bd-agent uses them for its read-only tools.

The rest of the package is behind the new default feature `repository`. Without default features only `report` remains, and gix is not a dependency.

## 0.6.0 · Unreleased

One inspection, named comparisons and errors that describe themselves. There are no compatibility aliases.

| 0.5.0 | 0.6.0 |
| --- | --- |
| `inspect(root) -> Status` | `inspect(root, 0)?.status` |
| `inspect_full(root, limit) -> RepoSnapshot` | `inspect(root, limit) -> Snapshot` |
| `diff_file(root, path, staged: bool, context)` | `diff_file(root, path, Comparison, context)` |
| `unstage_hunk(root, &diff, index, context)` | `unstage_hunk(root, &diff, index)`, using `FileDiff::context` |
| `diff::fingerprint(bytes) -> u64` | `Fingerprint::of(bytes)` |
| `diff::{…}` module | types and `diff_text` at the crate root |

`Error` implements `Display` and `std::error::Error`.

## 0.5.0 · Unreleased

Inspect a trusted Git worktree through gix. See [current behavior](README.md).
