# Trust boundary

Use explicitly trusted repositories. Local configuration, attributes, worktree links and filters can affect reads. Isolated gix settings do not provide a sandbox. Keep credentials and external remotes out of fixtures.

Report failures privately with the revision, impact and a minimal synthetic reproduction. Exclude private paths, content, secrets and personal logs.

Reviewed workflow effects accept typed operations, never an arbitrary shell
command. Review construction is local-only; the executing client must obtain
deliberate confirmation. The review is checked again immediately before
execution; it is not a transaction against concurrent external processes.
Remote operations require configured names; normal pushes are non-force and
the distinct history rewrite binds an explicit force-with-lease to the
cached upstream commit. Remote URLs are not retained in review text. Git's
normal terminal output/authentication, hooks, filters and trusted local
configuration still apply. Unconditional force/reset and remote deletion
are not supplied. Clean gates refuse unrelated edits for integration/apply;
stash save moves tracked changes only.
