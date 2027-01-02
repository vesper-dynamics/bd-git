# Changes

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
