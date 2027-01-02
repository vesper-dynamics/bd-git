//! Bind a draft to the visible staged entries and run Git on a private copy.
use super::{Operation, Review, prepare};
use crate::{
    CommitBase, Error, Execution,
    process::{self, Run},
    repository::{commit_id, open_trusted},
};
use std::{
    fs, io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

impl CommitBase {
    /// Prepare a client request. A commit or amendment must still match the
    /// branch, parent and staged entries seen in the originating snapshot.
    pub fn prepare(&self, root: &Path, operation: Operation) -> Result<Review, Error> {
        let review = prepare(root, operation)?;
        if matches!(review.operation, Operation::Commit(_) | Operation::Amend(_))
            && review.base != *self
        {
            return Err(Error::Stale);
        }
        Ok(review)
    }
}

struct IndexCopy(PathBuf);

impl Drop for IndexCopy {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

impl IndexCopy {
    fn create(dir: &Path) -> Result<Self, Error> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("bd-git-commit-{}-{n}", std::process::id()));
        let mut source = fs::File::open(dir.join("index")).map_err(|_| Error::Stale)?;
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .map_err(|_| Error::Status)?;
        let copy = Self(path);
        io::copy(&mut source, &mut file).map_err(|_| Error::Status)?;
        Ok(copy)
    }
}

impl Review {
    pub(super) fn commit(&self, step: Run<'_>, execution: &mut Execution<'_>) -> Result<(), Error> {
        let root = &self.root;
        let (_, repo) = open_trusted(root)?;
        let copy = IndexCopy::create(repo.git_dir())?;
        let index = Some(copy.0.as_path());
        let listing = ["ls-files", "--stage", "-z"];
        if process::fingerprint_index(root, &listing, index)? != self.base.entries {
            return Err(Error::Stale);
        }
        let tree = process::write(root, &["write-tree"], b"", index)?;
        let parents = match &self.base.head {
            Some(id) if matches!(self.operation, Operation::Amend(_)) => {
                process::one(root, &["show", "-s", "--format=%P", id])?
            }
            other => other.clone().unwrap_or_default(),
        };
        if !self.base.matches_head(root)?
            || process::fingerprint(root, &listing)? != self.base.entries
        {
            return Err(Error::Stale);
        }
        // Git still owns signing, hooks and the actual ref transaction. A
        // concurrent add cannot change this input or be reset by our commit.
        if let Err(error) = process::run(root, &Run { index, ..step }, execution) {
            if self.base.matches_head(root) != Ok(true) {
                return Err(Error::Command("HEAD changed while Git was stopping. Check the latest commit and staged changes before retrying.".into()));
            }
            return Err(error);
        }
        let verify = || -> Result<bool, Error> {
            let id = commit_id(root, "HEAD")?;
            let actual = process::read(root, &["show", "-s", "--format=%T", &id])?;
            let mut expected = self.base.clone();
            expected.head = Some(id.clone());
            Ok(actual == tree
                && process::one(root, &["show", "-s", "--format=%P", &id])? == parents
                && expected.matches_head(root)?
                && process::fingerprint(root, &listing)? == self.base.entries)
        };
        if verify() != Ok(true) {
            return Err(Error::Command("Git committed, but the resulting branch, parents, tree or index could not be confirmed. Inspect HEAD and staged changes before retrying.".into()));
        }
        Ok(())
    }
}

impl CommitBase {
    pub(super) fn matches_head(&self, root: &Path) -> Result<bool, Error> {
        let (_, repo) = open_trusted(root)?;
        let h = repo.head().map_err(|_| Error::Head)?;
        Ok(
            h.referent_name().map(|r| r.shorten().to_string()) == self.branch
                && h.id().map(|id| id.to_string()) == self.head,
        )
    }
}
