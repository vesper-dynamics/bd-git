//! Git for Baby Dragon applications: inspection, token-level diffs and
//! reviewed operations, shared by the terminal (`spool`) and desktop
//! (`bd-vcs`) clients.
//!
//! - Read with [`inspect`], [`workflow::catalog`], [`history`], [`diff_file`],
//!   [`diff_commit`] and [`conflict`]. Reads never write.
//! - Stage with [`stage`], [`unstage`] and their hunk and all-files forms.
//! - Everything else is a [`workflow::Operation`]: prepare it, show its
//!   review, then execute it. Changed input is refused.
//! - [`actions`] lists what a person can do with a selection, so that every
//!   client offers the same things.
//! - Start with [`discover`], [`init`] or [`clone`](fn@clone).
//!
//! The default `repository` feature holds everything except [`report`], which
//! needs only the Git program, and [`names`], which needs only the files. A
//! reader of these can leave gix out.
#![deny(missing_docs)]

pub mod names;
pub mod report;

#[cfg(feature = "repository")]
pub mod actions;
#[cfg(feature = "repository")]
pub mod workflow;

#[cfg(feature = "repository")]
mod conflict;
#[cfg(feature = "repository")]
mod diff;
#[cfg(feature = "repository")]
mod error;
#[cfg(feature = "repository")]
mod history;
#[cfg(feature = "repository")]
mod index;
#[cfg(feature = "repository")]
mod patch;
#[cfg(feature = "repository")]
mod path;
#[cfg(feature = "repository")]
mod process;
#[cfg(feature = "repository")]
mod recovery;
#[cfg(feature = "repository")]
mod refs;
#[cfg(feature = "repository")]
mod repository;
#[cfg(feature = "repository")]
mod setup;
#[cfg(feature = "repository")]
mod status;

#[cfg(feature = "repository")]
pub use {
    conflict::{Conflict, conflict},
    diff::{DiffHunk, DiffLine, DiffSpan, FileDiff, Fingerprint, LineKind, SpanKind, diff_text},
    error::Error,
    history::{CommitSummary, HistoryOptions, history},
    index::{stage, stage_all, unstage, unstage_all},
    patch::{PatchSource, diff_commit, diff_file, diff_stash, export, stage_hunk, unstage_hunk},
    path::RepoPath,
    process::{ASKPASS, Execution, Prompts},
    refs::Branch,
    repository::{discover, editable_file, untracked_file},
    setup::{CloneOptions, RemoteUrl, clone, init},
    status::{ChangeKind, CommitBase, FileEntry, Snapshot, Status, inspect},
};

/// Which two sides of a worktree a file comparison reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    /// The index against the file on disk, including untracked files.
    Worktree,
    /// HEAD against the index.
    Staged,
}
