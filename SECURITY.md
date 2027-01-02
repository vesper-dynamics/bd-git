# Trust boundary

Use only repositories you trust. Their configuration, hooks, attributes, filters and credential helpers run with your rights, as they do in Git. A repository that belongs to another user is refused.

- Callers choose typed operations, never a command line. Names that could be read as options are refused, paths are passed literally, and addresses that run a helper program are refused.
- Passwords inside a remote address are hidden in reviews, debug output and error messages. They remain in Git's configuration if you put them there.
- bd-git never stores an answer to a password question. `Prompts` passes the question to the terminal or to a program of the client.
- Git's output, commit text and file names are untrusted. Clients must remove control characters; `RepoPath`, `DiffSpan::display` and action labels already do.
- A review is checked again just before it runs. This guards against accidents, not against another process that acts at the same moment.
- Kept copies stay in the repository until deleted, including secrets that were discarded.

Report failures privately with the revision, impact and a minimal synthetic reproduction. Exclude private paths, content, secrets and personal logs.
