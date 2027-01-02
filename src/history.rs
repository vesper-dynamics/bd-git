//! Commits reachable from HEAD or any other reference.
use crate::{
    Error, RepoPath,
    process::{fields, read},
    repository::{commit_id, open_trusted, short},
};
use std::{ffi::OsString, path::Path};

/// One commit in repository history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitSummary {
    /// Full hex object ID.
    pub id: String,
    /// Short 7-character hex prefix.
    pub short_id: String,
    /// Parent commits. A merge has several, the first commit none.
    pub parents: Vec<String>,
    /// First line of the commit message.
    pub summary: String,
    /// The complete message.
    pub message: String,
    /// Commit author display name.
    pub author: String,
    /// Commit author address.
    pub email: String,
    /// Author Unix timestamp in seconds.
    pub timestamp: i64,
}

/// Which part of history to read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HistoryOptions {
    /// Branch, tag or commit to start from, or HEAD.
    pub reference: Option<String>,
    /// Only commits that changed this file, followed through renames.
    pub path: Option<RepoPath>,
    /// Commits to pass over first, for reading page by page.
    pub skip: usize,
    /// The most commits to return.
    pub limit: usize,
}

impl HistoryOptions {
    /// The latest `limit` commits of HEAD.
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            ..Self::default()
        }
    }
}

/// Read commits, newest first. An unborn branch has none.
pub fn history(root: &Path, options: &HistoryOptions) -> Result<Vec<CommitSummary>, Error> {
    let (root, repo) = open_trusted(root)?;
    let start = match &options.reference {
        Some(reference) => commit_id(&root, reference)?,
        None => match repo.head().map_err(|_| Error::Head)?.id() {
            Some(id) => id.to_string(),
            None => return Ok(Vec::new()),
        },
    };
    let mut args: Vec<OsString> = [
        "log",
        "-z",
        "--no-show-signature",
        "--no-color",
        "--encoding=UTF-8",
        "--format=tformat:%H%x00%P%x00%an%x00%ae%x00%at%x00%B",
    ]
    .map(OsString::from)
    .to_vec();
    // Git skips commits before it follows a file, so pages are cut here then.
    let (count, skip, drop) = match options.path {
        Some(_) => (options.limit.saturating_add(options.skip), 0, options.skip),
        None => (options.limit, options.skip, 0),
    };
    args.push(format!("--max-count={count}").into());
    args.push(format!("--skip={skip}").into());
    if options.path.is_some() {
        args.extend(["--follow", "--no-patch"].map(OsString::from));
    }
    args.extend([start.into(), "--".into()]);
    if let Some(path) = &options.path {
        args.push(path.as_os_str().into());
    }
    let bytes = read(&root, &args)?;
    let values: Vec<String> = fields(&bytes)
        .map(|field| String::from_utf8_lossy(field).into_owned())
        .collect();
    let mut commits = Vec::with_capacity(values.len() / 6);
    for record in values.chunks(6).skip(drop) {
        let [id, parents, author, email, time, message] = record else {
            return Err(Error::Status);
        };
        commits.push(CommitSummary {
            id: id.clone(),
            short_id: short(id).to_owned(),
            parents: parents.split_whitespace().map(str::to_owned).collect(),
            summary: message.lines().next().unwrap_or_default().to_owned(),
            message: message.trim_end().to_owned(),
            author: author.clone(),
            email: email.clone(),
            timestamp: time.parse().unwrap_or(0),
        });
    }
    Ok(commits)
}
