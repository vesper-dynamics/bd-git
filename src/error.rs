//! Failures shared by reads, reviews and operations.
use std::fmt;

/// Inspection or operation failure. A failed query never produces a clean status.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// Could not open the supplied repository.
    Open,
    /// Bare repository or a path other than the worktree root.
    Root,
    /// HEAD could not be read.
    Head,
    /// Incomplete status, history or comparison.
    Status,
    /// The repository uses a storage format this engine cannot read.
    Unsupported(&'static str),
    /// Supplied path, name or message was invalid.
    Invalid,
    /// The repository changed since the operation or comparison was reviewed.
    Stale,
    /// The operation is not safe or not possible in the current state, and why.
    Refused(String),
    /// Git reported a failure, with its own message when it gave one.
    Command(String),
    /// Git stopped part way and waits for conflicts to be resolved, or for the
    /// operation to be continued, skipped or aborted.
    Stopped(String),
    /// The caller cancelled and Git was stopped.
    Cancelled,
}

impl Error {
    pub(crate) fn refused(reason: impl Into<String>) -> Self {
        Self::Refused(reason.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Open => "the repository could not be opened",
            Self::Root => "the path is not the root of a Git worktree",
            Self::Head => "HEAD or the commit could not be read",
            Self::Status => "the repository could not be read completely",
            Self::Invalid => "the request is not valid for this repository",
            Self::Stale => "the repository changed since it was reviewed",
            Self::Cancelled => "cancelled; refresh to see what had already completed",
            Self::Unsupported(what) => {
                return write!(f, "this repository uses {what}, which is not supported");
            }
            Self::Command(text) if text.is_empty() => "Git reported a failure",
            Self::Stopped(text) if text.is_empty() => "Git stopped before finishing",
            Self::Refused(text) | Self::Command(text) | Self::Stopped(text) => text,
        })
    }
}

impl std::error::Error for Error {}
