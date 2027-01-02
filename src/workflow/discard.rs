//! Prepare the replacement off to the side. Preserve any unexpected
//! displaced file even if another writer wins the last race with rename.
use super::{Review, guard::disk_id};
use crate::{Error, RepoPath, process, repository::open_trusted};
use rustix::fs::{CWD, Mode, OFlags, RenameFlags, openat, renameat_with};
use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Scratch {
    path: PathBuf,
    keep: bool,
}
impl Drop for Scratch {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

// Hold the actual parent directory open and never walk through a link.
fn parent(root: &Path, path: &Path) -> Result<std::os::fd::OwnedFd, Error> {
    let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let open = |fd: &std::os::fd::OwnedFd, name: &OsStr| openat(fd, name, flags, Mode::empty());
    let mut dir = openat(CWD, root, flags, Mode::empty()).map_err(|_| Error::Status)?;
    for part in path.parent().ok_or(Error::Invalid)?.iter() {
        dir = match open(&dir, part) {
            Ok(child) => child,
            Err(rustix::io::Errno::NOENT) => {
                rustix::fs::mkdirat(&dir, part, Mode::from_raw_mode(0o777))
                    .map_err(|_| Error::Stale)?;
                open(&dir, part).map_err(|_| Error::Stale)?
            }
            Err(_) => return Err(Error::Stale),
        };
    }
    Ok(dir)
}

impl Review {
    pub(super) fn discard(
        &self,
        path: &RepoPath,
        expected: Option<u64>,
        patch: Option<&(Vec<String>, Vec<u8>)>,
    ) -> Result<(), Error> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = &self.root;
        let (_, repo) = open_trusted(root)?;
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = repo
            .git_dir()
            .join(format!("bd-git-discard-{}-{n}", std::process::id()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|_| Error::Status)?;
        let mut scratch = Scratch {
            path: dir,
            keep: false,
        };
        let target = root.join(path);
        let replacement = scratch.path.join(path);
        if let Some((args, input)) = patch {
            fs::create_dir_all(replacement.parent().ok_or(Error::Invalid)?)
                .map_err(|_| Error::Status)?;
            if expected.is_some() {
                crate::editable_file(root, path)?;
                fs::copy(&target, &replacement).map_err(|_| Error::Status)?;
                if disk_id(&replacement)? != expected {
                    return Err(Error::Stale);
                }
            }
            let mut args = args.clone();
            args.insert(1, "--no-index".into());
            process::write(&scratch.path, &args, input, None)?;
        } else {
            let mut prefix = std::ffi::OsString::from("--prefix=");
            prefix.push(&scratch.path);
            prefix.push("/");
            process::write(
                root,
                &[
                    OsStr::new("checkout-index"),
                    &prefix,
                    OsStr::new("--"),
                    path.as_os_str(),
                ],
                b"",
                None,
            )?;
        }
        let dir = parent(root, path.as_path())?;
        let leaf = path.as_path().file_name().ok_or(Error::Invalid)?;
        if disk_id(&target)? != expected
            || !self.base.matches_head(root)?
            || process::fingerprint(root, &["ls-files", "--stage", "-z"])? != self.base.entries
        {
            return Err(Error::Stale);
        }
        let flags = if expected.is_some() {
            RenameFlags::EXCHANGE
        } else {
            RenameFlags::NOREPLACE
        };
        renameat_with(CWD, &replacement, &dir, leaf, flags).map_err(|_| {
            Error::refused("Cannot safely replace this file. Refresh and check the filesystem.")
        })?;
        scratch.keep = expected.is_some();
        if scratch.keep && disk_id(&replacement) != Ok(expected) {
            // Do not roll back over another write or delete the displaced data.
            return Err(Error::Command(format!(
                "Discard raced another writer. Check {path}. The displaced entry is at {}.",
                crate::path::escape(replacement.as_os_str().as_encoded_bytes())
            )));
        }
        scratch.keep = false;
        Ok(())
    }
}
