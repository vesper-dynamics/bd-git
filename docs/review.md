# Reviewing a change

Git owns object identity, index and worktree semantics. A comparison names both sides and keeps Git's exact bytes, or says why it cannot be shown. An AI proposal may instead compare two editor snapshots. Keep a common presentation model for both sources, with authorship, revision identity and visible fallback reasons.

Start with an exact line view. Offer an inline or split structural view inspired by [GitComet](https://docs.gitcomet.dev/getting-started/reviewing-changes/). Preserve a way to inspect raw lines when a structural view hides formatting changes. Stage only a revalidated patch against the exact Git inputs. Never derive a patch from the visible highlights.

[Difftastic](https://github.com/Wilfred/difftastic) is MIT licensed. Its [CLI implementation](https://difftastic.wilfred.me.uk/rustdoc/src/difft/options.rs.html) gates JSON behind `DFT_UNSTABLE`. Evaluate a pinned executable with a versioned decoder, bounded inputs, timeout and cancellation. Check parser licenses before bundling. Unsupported syntax, invalid output, timeouts or a missing executable should preserve the line view and explain why. Show binary metadata separately.

Both clients use the same comparison. Neither derives a patch from what it draws.
