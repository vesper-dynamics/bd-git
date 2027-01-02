//! Local Git inspection, in-place inline diffs, and explicit repository actions
//! for Baby Dragon terminal (`spool`) and desktop (`bd-vcs`) applications.
//!
//! The default `repository` feature holds everything except [`report`], which
//! needs only the Git program. A reader of Git's text can leave gix out.
#![deny(missing_docs)]

#[cfg(feature = "repository")]
mod diff;
#[cfg(feature = "repository")]
mod read;
pub mod report;
#[cfg(feature = "repository")]
mod repository;
#[cfg(feature = "repository")]
pub mod workflow;

#[cfg(feature = "repository")]
pub use diff::{
    DiffHunk, DiffLine, DiffSpan, FileDiff, Fingerprint, LineKind, SpanKind, diff_text,
};
#[cfg(feature = "repository")]
pub use repository::{
    BranchInfo, ChangeKind, CommitSummary, Error, FileEntry, Snapshot, Status, commit,
    create_branch, diff_commit, diff_file, discard, editable_file, inspect, stage, stage_all,
    stage_hunk, switch_branch, unstage, unstage_all, unstage_hunk,
};
#[cfg(feature = "repository")]
use repository::{MAX_DIFF_BYTES, open_trusted, validate_ref_label, validate_rel_path};

/// Which two sides of a worktree a file comparison reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    /// The index against the file on disk, including untracked files.
    Worktree,
    /// HEAD against the index.
    Staged,
}
