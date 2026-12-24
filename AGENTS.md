# Working on bd-git

Inspect a trusted Git worktree through gix.

Read [the checkpoint](HANDOFF.md) and check `git status -sb` and recent commits. Preserve unrelated work. Start at [the owner](src/lib.rs) and [the focused check](tests/worktree.rs). Run `cargo test --locked --test worktree`.

Preserve Git’s index and worktree. Keep staged entries separate from worktree entries. Any failed comparison must fail the read.

Use a module ownership header, document public contracts and follow Rustfmt. Test synthetic inputs and the affected consumer. Run `./scripts/check`, review staged changes and use `Agent:` and `Requested-by:` trailers. Keep commits local unless publication is authorized.
