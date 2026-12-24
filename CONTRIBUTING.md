# Contributing

Start with [the project guide](AGENTS.md). Reproduce a single behavior with synthetic inputs. Preserve Git’s index and worktree. Keep staged entries separate from worktree entries. Any failed comparison must fail the read.

Use the pinned Rust toolchain on Linux. Run `cargo test --locked --test worktree` from this checkout, then `./scripts/check`. Update the relevant guide and [handoff](HANDOFF.md) with observed results and limits. Check affected callers from their own checkout and refresh the integration map after committing.
