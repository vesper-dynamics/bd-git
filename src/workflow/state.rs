//! Local branches, remote-tracking state, stashes and active integration markers.
use super::git::{lines, one, read, refs, valid_oid};
use crate::{Error, open_trusted};
use std::path::Path;
/// Integration currently in progress; continue/abort are only offered for
/// actual operation markers, not inferred from error messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Integration {
    /// Merge stopped before completion.
    Merge,
    /// Rebase stopped before completion.
    Rebase,
    /// Cherry-pick stopped before completion.
    CherryPick,
    /// Revert stopped before completion.
    Revert,
}
impl Integration {
    /// Name used for display and the corresponding Git subcommand.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
        }
    }
}

/// A stable stash identity plus its current reflog selector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stash {
    /// Exact reflog selector (e.g. stash@{0}).
    pub selector: String,
    /// Commit ID, used to reject a changed selector.
    pub id: String,
    /// User-facing description; not a command argument.
    pub summary: String,
}
/// Current tracking destination, without reading or displaying credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upstream {
    /// Configured remote name.
    pub remote: String,
    /// Full remote branch ref, e.g. refs/heads/main.
    pub reference: String,
}
/// Read-only workflow state for terminal/workspace clients.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Catalog {
    /// Current local branch, if attached.
    pub branch: Option<String>,
    /// Current commit, if born.
    pub head: Option<String>,
    /// Configured remote names, never URLs.
    pub remotes: Vec<String>,
    /// Cached remote-tracking branch labels (no symbolic remote HEAD).
    pub remote_branches: Vec<String>,
    /// Tracking configuration if present.
    pub upstream: Option<Upstream>,
    /// Ahead and behind counts versus the locally cached upstream.
    pub divergence: Option<(u64, u64)>,
    /// Stashes ordered most-recent first.
    pub stashes: Vec<Stash>,
    /// Local tag names.
    pub tags: Vec<String>,
    /// Unmerged UTF-8 paths in the index.
    pub conflicts: Vec<String>,
    /// Active integration if present.
    pub integration: Option<Integration>,
    /// Clean index and worktree (including untracked files).
    pub clean: bool,
}
/// Read local state only; no fetch, credentials, config writes or worktree changes.
pub fn catalog(root: &Path) -> Result<Catalog, Error> {
    let (root, repo) = open_trusted(root)?;
    let h = repo.head().map_err(|_| Error::Head)?;
    let branch = h.referent_name().map(|r| r.shorten().to_string());
    let head = h.id().map(|id| id.to_string());
    let remotes = lines(&root, &["remote"])?;
    let upstream = branch.as_ref().and_then(|branch| {
        let full = format!("refs/heads/{branch}");
        let line = one(
            &root,
            &[
                "for-each-ref",
                "--format=%(upstream:remotename)%09%(upstream:remoteref)",
                &full,
            ],
        )
        .ok()?;
        let (remote, reference) = line.split_once('\t')?;
        if remote.is_empty() || !reference.starts_with("refs/heads/") {
            return None;
        }
        Some(Upstream {
            remote: remote.to_owned(),
            reference: reference.to_owned(),
        })
    });
    let divergence = upstream.as_ref().and_then(|_| {
        let result = one(
            &root,
            &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
        )
        .ok()?;
        let mut counts = result.split_whitespace();
        Some((counts.next()?.parse().ok()?, counts.next()?.parse().ok()?))
    });
    let stashes = lines(&root, &["stash", "list", "--format=%H%x09%gd%x09%s"])?
        .into_iter()
        .map(|line| {
            let mut parts = line.splitn(3, '\t');
            let id = parts.next().ok_or(Error::Status)?.to_owned();
            let selector = parts.next().ok_or(Error::Status)?.to_owned();
            let summary = parts.next().ok_or(Error::Status)?.to_owned();
            if !valid_oid(&id) || !selector.starts_with("stash@{") || !selector.ends_with('}') {
                return Err(Error::Status);
            }
            Ok(Stash {
                id,
                selector,
                summary,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let tags = refs(&root, "refs/tags")?;
    let remote_branches = lines(
        &root,
        &[
            "for-each-ref",
            "--format=%(refname:strip=2)%09%(symref)",
            "refs/remotes",
        ],
    )?
    .into_iter()
    .filter_map(|line| {
        let (name, symbolic) = line.split_once('\t')?;
        symbolic.is_empty().then(|| name.to_owned())
    })
    .collect();
    let raw = read(&root, &["diff", "--name-only", "--diff-filter=U", "-z"])?;
    let conflicts = std::str::from_utf8(&raw)
        .map_err(|_| Error::Status)?
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let dir = repo.git_dir();
    let integration = if dir.join("rebase-merge").exists() || dir.join("rebase-apply").exists() {
        Some(Integration::Rebase)
    } else if dir.join("CHERRY_PICK_HEAD").exists() {
        Some(Integration::CherryPick)
    } else if dir.join("REVERT_HEAD").exists() {
        Some(Integration::Revert)
    } else if dir.join("MERGE_HEAD").exists() {
        Some(Integration::Merge)
    } else {
        None
    };
    let clean = read(
        &root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?
    .is_empty();
    Ok(Catalog {
        branch,
        head,
        remotes,
        remote_branches,
        upstream,
        divergence,
        stashes,
        tags,
        conflicts,
        integration,
        clean,
    })
}
