//! Every operation a person can review. No raw command or arbitrary refspec.
use super::Stash;
use crate::{FileDiff, RemoteUrl, RepoPath, recovery::Recovery};
use std::path::PathBuf;

/// Which index stage to restore into an unresolved path; stage 2/3 are literal
/// Git sides, whose human interpretation changes during a rebase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictSide {
    /// Index stage 2, Git "ours".
    Ours,
    /// Index stage 3, Git "theirs".
    Theirs,
}

/// How a pull joins your commits with the fetched ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullMode {
    /// Move the branch forward only; refuse if both sides have commits.
    FastForward,
    /// Merge the fetched commits.
    Merge,
    /// Replay your commits on top of the fetched ones.
    Rebase,
}

/// Explicit user-selectable Git operation.
///
/// Branch, tag and remote names refer to existing ones unless an operation
/// creates them. Commits are full object IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    /// Commit the staged changes with this message.
    Commit(String),
    /// Replace the last commit: with the staged changes added, and with a new
    /// message if one is given.
    Amend(Option<String>),
    /// Take back the last commit and leave its changes staged.
    UndoCommit,
    /// Return one tracked file to its staged version.
    Discard(RepoPath),
    /// Remove one reviewed unstaged hunk from the file on disk.
    DiscardHunk(Box<FileDiff>, usize),
    /// Apply a patch to the files on disk.
    ApplyPatch {
        /// The patch file's contents.
        patch: Vec<u8>,
        /// Stage the result as well.
        stage: bool,
    },

    /// Fetch configured remote.
    Fetch {
        /// Remote name.
        remote: String,
        /// Forget remote-tracking branches deleted on the remote.
        prune: bool,
    },
    /// Push current branch to the named configured remote, never force.
    Push(String),
    /// Publish rewritten history only with an exact cached upstream lease.
    ForcePushWithLease,
    /// Fetch the configured upstream, then join it as chosen.
    Pull(PullMode),
    /// Merge a local or remote-tracking branch.
    Merge(String),
    /// Rebase current branch onto a local or remote-tracking branch.
    Rebase(String),
    /// Merge the cached configured upstream commit.
    MergeUpstream,
    /// Rebase current branch onto the cached configured upstream commit.
    RebaseUpstream,
    /// Cherry-pick an exact commit ID.
    CherryPick(String),
    /// Revert an exact commit ID.
    Revert(String),

    /// Switch to an existing local branch.
    SwitchBranch(String),
    /// Look at one commit without a branch.
    SwitchCommit(String),
    /// Create a local branch.
    CreateBranch {
        /// New branch name.
        name: String,
        /// Branch, tag or commit to start from, or HEAD.
        start: Option<String>,
        /// Switch to it as well.
        switch: bool,
    },
    /// Create and switch to a local branch tracking a cached remote branch.
    TrackRemote(String),
    /// Rename a local branch.
    RenameBranch {
        /// Existing name.
        from: String,
        /// New name.
        to: String,
    },
    /// Choose the remote-tracking branch a local branch follows, or none.
    SetUpstream {
        /// Local branch.
        branch: String,
        /// Such as `origin/main`.
        upstream: Option<String>,
    },
    /// Delete a local branch.
    DeleteBranch {
        /// Local branch.
        name: String,
        /// Also if its commits are merged nowhere. They are kept as a recovery.
        unmerged: bool,
    },

    /// Save changes as a stash and remove them from the worktree.
    StashSave {
        /// Description, or Git's default one.
        message: Option<String>,
        /// Include untracked files. Ignored files always stay.
        untracked: bool,
    },
    /// Apply and retain selected stash.
    StashApply(Stash),
    /// Apply and remove selected stash on success.
    StashPop(Stash),
    /// Remove selected stash. It is kept as a recovery.
    StashDrop(Stash),

    /// Create a tag at an exact commit.
    TagCreate {
        /// New tag name.
        name: String,
        /// Exact commit ID.
        commit: String,
        /// Makes it an annotated tag.
        message: Option<String>,
    },
    /// Delete a selected local tag (not a remote tag).
    TagDelete(String),
    /// Publish one local tag.
    TagPush {
        /// Remote name.
        remote: String,
        /// Local tag.
        name: String,
    },
    /// Delete a tag on the remote that also exists here.
    TagDeleteRemote {
        /// Remote name.
        remote: String,
        /// Local tag.
        name: String,
    },

    /// Configure a remote.
    RemoteAdd {
        /// New remote name.
        name: String,
        /// Its address.
        url: RemoteUrl,
    },
    /// Rename a remote and its remote-tracking branches.
    RemoteRename {
        /// Existing name.
        from: String,
        /// New name.
        to: String,
    },
    /// Change the address of a remote.
    RemoteSetUrl {
        /// Remote name.
        name: String,
        /// Its new address.
        url: RemoteUrl,
    },
    /// Forget a remote and its remote-tracking branches.
    RemoteRemove(String),

    /// Check a branch out in a new folder.
    WorktreeAdd {
        /// New absolute folder outside this worktree.
        path: PathBuf,
        /// Branch to check out.
        branch: String,
        /// Create the branch first, at HEAD.
        create: bool,
    },
    /// Delete a linked worktree that has no changes.
    WorktreeRemove(PathBuf),
    /// Protect a linked worktree from removal.
    WorktreeLock(PathBuf),
    /// Allow removal again.
    WorktreeUnlock(PathBuf),
    /// Forget worktrees whose folders are gone.
    WorktreePrune,

    /// Continue the current integration after staged conflict resolutions.
    Continue,
    /// Abort the current integration.
    Abort,
    /// Skip the current stopped rebase/cherry-pick/revert step.
    Skip,
    /// Restore one conflict side without staging it.
    Resolve {
        /// Repository-relative unmerged path.
        path: RepoPath,
        /// Exact index side to take.
        side: ConflictSide,
    },
    /// Stage a conflicted file as it is on disk, or its deletion.
    MarkResolved {
        /// Repository-relative unmerged path.
        path: RepoPath,
        /// Accept a file that still contains conflict markers.
        with_markers: bool,
    },

    /// Bring kept work back.
    Restore(Recovery),
    /// Delete a kept copy for good.
    Forget(Recovery),
}
