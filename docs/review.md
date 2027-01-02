# Reviewing a change

Git owns object identity, index and worktree semantics. A comparison names both sides and keeps Git's exact bytes, or says why it cannot be shown. An AI proposal may instead compare two editor snapshots. Keep a common presentation model for both sources, with authorship, revision identity and visible fallback reasons.

Start with an exact line view. Offer an inline or split structural view inspired by [GitComet](https://docs.gitcomet.dev/getting-started/reviewing-changes/). Preserve a way to inspect raw lines when a structural view hides formatting changes. Stage only a revalidated patch against the exact Git inputs. Never derive a patch from the visible highlights.

The shared [inline diff engine](../src/diff.rs) pairs similar changed lines using
bounded longest-common-subsequence matching on code, word and punctuation
tokens. It provides an inline or unified line view, not a syntax-tree diff.
[Difftastic](https://github.com/Wilfred/difftastic) was considered as an
alternative but is not a dependency or implementation of this engine.
Binary and mode-only changes are shown separately.

Both clients use the same comparison. Neither derives a patch from what it draws.
