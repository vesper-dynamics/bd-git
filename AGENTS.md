# Working on bd-git

Own every Git read and reviewed Git operation of the project family.

Follow the [shared rules](../baby-dragon/AGENTS.md). [HANDOFF.md](HANDOFF.md) says what is true now.

**Start in** [src/lib.rs](src/lib.rs), [src/workflow/operation.rs](src/workflow/operation.rs) and [tests/safety.rs](tests/safety.rs).

**Rules here**

- Reads preserve Git's index and worktree. Keep staged entries separate from worktree entries.
- Any failed comparison must fail the read.
- Mutations are typed, reviewed plans that refuse changed state. Normal push never forces.
- An operation that removes work keeps a recovery copy first, or refuses. Test the lost case, not only the success.
- Only `src/process.rs` and `src/report.rs` start Git. Offer new operations through `src/actions.rs`, so both clients gain them.

**Focused check** `cargo test --locked --test safety`
