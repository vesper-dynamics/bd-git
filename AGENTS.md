# Working on bd-git

Inspect a trusted Git worktree through gix and run reviewed Git operations.

Follow the [shared rules](../baby-dragon/AGENTS.md). [HANDOFF.md](HANDOFF.md) says what is true now.

**Start in** [src/lib.rs](src/lib.rs) and [tests/worktree.rs](tests/worktree.rs).

**Rules here**

- Reads preserve Git's index and worktree. Keep staged entries separate from worktree entries.
- Any failed comparison must fail the read.
- Mutations are typed, reviewed plans that refuse changed state. Normal push never forces.

**Focused check** `cargo test --locked --test worktree`
