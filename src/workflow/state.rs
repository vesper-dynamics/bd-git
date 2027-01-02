//! Tracking state, stashes, tags, worktrees and active integrations.
use crate::{
    Error, FileEntry, RemoteUrl, RepoPath,
    process::{fields, lines, one, read},
    recovery::{self, Recovery},
    repository::{open_trusted, valid_id},
    status::entries,
};
use std::{
    ffi::{OsStr, OsString},
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};

/// Integration currently in progress, read from Git's own markers.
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

impl Upstream {
    /// Short label such as `origin/main`.
    pub fn label(&self) -> String {
        format!("{}/{}", self.remote, self.branch())
    }

    /// Branch name on the remote.
    pub fn branch(&self) -> &str {
        self.reference
            .strip_prefix("refs/heads/")
            .unwrap_or(&self.reference)
    }
}

/// One worktree that belongs to the repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    /// Exact absolute path.
    pub path: PathBuf,
    /// Checked out commit, if any.
    pub head: Option<String>,
    /// Checked out branch, if any.
    pub branch: Option<String>,
    /// The repository's first worktree, which cannot be removed.
    pub main: bool,
    /// The worktree that was inspected.
    pub current: bool,
    /// Why it is locked against removal, possibly an empty reason.
    pub locked: Option<String>,
    /// Its folder is gone, so only its record remains.
    pub missing: bool,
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
    /// Local tag names, newest version first.
    pub tags: Vec<String>,
    /// Unmerged paths in the index.
    pub conflicts: Vec<RepoPath>,
    /// Active integration if present.
    pub integration: Option<Integration>,
    /// Every worktree of this repository, the main one first.
    pub worktrees: Vec<Worktree>,
    /// Work kept from before it was removed, newest first.
    pub recoveries: Vec<Recovery>,
    /// Clean index and worktree, including untracked files.
    pub clean: bool,
    /// Clean index and tracked files. Untracked files may exist.
    pub tracked_clean: bool,
}

/// Read local state only; no fetch, credentials, config writes or worktree changes.
pub fn catalog(root: &Path) -> Result<Catalog, Error> {
    let (root, repo) = open_trusted(root)?;
    let h = repo.head().map_err(|_| Error::Head)?;
    let branch = h.referent_name().map(|r| r.shorten().to_string());
    let head = h.id().map(|id| id.to_string());
    let upstream = branch.as_ref().and_then(|branch| upstream(&root, branch));
    let divergence = upstream.as_ref().and_then(|_| {
        let result = one(
            &root,
            &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
        )
        .ok()?;
        let mut counts = result.split_whitespace();
        Some((counts.next()?.parse().ok()?, counts.next()?.parse().ok()?))
    });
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
    let files = entries(&root, None)?;
    Ok(Catalog {
        branch,
        head,
        remotes: lines(&root, &["remote"])?,
        remote_branches,
        upstream,
        divergence,
        stashes: stashes(&root)?,
        tags: lines(
            &root,
            &[
                "for-each-ref",
                "--sort=-version:refname",
                "--format=%(refname:strip=2)",
                "refs/tags",
            ],
        )?,
        conflicts: files
            .iter()
            .filter(|f| f.is_conflicted())
            .map(|f| f.path.clone())
            .collect(),
        integration: integration(repo.git_dir()),
        worktrees: worktrees(&root)?,
        recoveries: recovery::list(&root)?,
        clean: files.is_empty(),
        tracked_clean: files.iter().all(FileEntry::is_untracked),
    })
}

fn integration(dir: &Path) -> Option<Integration> {
    let has = |name: &str| dir.join(name).exists();
    if has("rebase-merge") || has("rebase-apply") {
        Some(Integration::Rebase)
    } else if has("CHERRY_PICK_HEAD") {
        Some(Integration::CherryPick)
    } else if has("REVERT_HEAD") {
        Some(Integration::Revert)
    } else if has("MERGE_HEAD") {
        Some(Integration::Merge)
    } else {
        None
    }
}

fn upstream(root: &Path, branch: &str) -> Option<Upstream> {
    let full = format!("refs/heads/{branch}");
    let format = "--format=%(upstream:remotename)%09%(upstream:remoteref)";
    let line = one(root, &["for-each-ref", format, &full]).ok()?;
    let (remote, reference) = line.split_once('\t')?;
    (!remote.is_empty() && reference.starts_with("refs/heads/")).then(|| Upstream {
        remote: remote.to_owned(),
        reference: reference.to_owned(),
    })
}

pub(super) fn stashes(root: &Path) -> Result<Vec<Stash>, Error> {
    // Any `log.date` or `log.showSignature` setting would change the selector.
    let args = [
        "-c",
        "log.date=default",
        "-c",
        "log.showSignature=false",
        "stash",
        "list",
        "--format=%H%x09%gd%x09%s",
    ];
    lines(root, &args)?
        .into_iter()
        .map(|line| {
            let mut parts = line.splitn(3, '\t').map(str::to_owned);
            let mut next = || parts.next().ok_or(Error::Status);
            let (id, selector, summary) = (next()?, next()?, next()?);
            if !valid_id(&id) || !selector.starts_with("stash@{") || !selector.ends_with('}') {
                return Err(Error::Status);
            }
            Ok(Stash {
                selector,
                id,
                summary,
            })
        })
        .collect()
}

fn worktrees(root: &Path) -> Result<Vec<Worktree>, Error> {
    let bytes = read(root, &["worktree", "list", "--porcelain", "-z"])?;
    let mut found: Vec<Worktree> = Vec::new();
    for field in fields(&bytes) {
        let (key, value) = match field.iter().position(|&b| b == b' ') {
            Some(at) => (&field[..at], &field[at + 1..]),
            None => (field, &b""[..]),
        };
        let text = || String::from_utf8_lossy(value).into_owned();
        if key == b"worktree" {
            let path = PathBuf::from(OsStr::from_bytes(value));
            found.push(Worktree {
                current: path.canonicalize().is_ok_and(|path| path == root),
                path,
                head: None,
                branch: None,
                main: found.is_empty(),
                locked: None,
                missing: false,
            });
            continue;
        }
        let Some(last) = found.last_mut() else {
            return Err(Error::Status);
        };
        match key {
            b"HEAD" => last.head = Some(text()).filter(|id| id.bytes().any(|b| b != b'0')),
            b"branch" => last.branch = Some(text().trim_start_matches("refs/heads/").to_owned()),
            b"locked" => last.locked = Some(text()),
            b"prunable" => last.missing = true,
            _ => {}
        }
    }
    Ok(found)
}

/// Where a configured remote fetches from, for showing or editing it.
pub fn remote_url(root: &Path, remote: &str) -> Result<RemoteUrl, Error> {
    let (root, _) = open_trusted(root)?;
    crate::refs::check_name(remote)?;
    let mut bytes = read(&root, &["config", "--get", &format!("remote.{remote}.url")])?;
    bytes.pop_if(|last| *last == b'\n');
    RemoteUrl::new(OsString::from_vec(bytes))
}
