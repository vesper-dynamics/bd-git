//! Bounded, literal Git subprocess reads and trusted-root command construction.
use crate::Error;
use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
};
pub(super) const READ_LIMIT: usize = 8 * 1024 * 1024;

pub(crate) fn command(root: &Path) -> Command {
    let mut c = Command::new("git");
    c.current_dir(root).arg("--literal-pathspecs");
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        c.env_remove(name);
    }
    c
}
pub(super) fn read(root: &Path, args: &[&str]) -> Result<Vec<u8>, Error> {
    let mut child = command(root)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Error::Command)?;
    let Some(out) = child.stdout.take() else {
        return Err(Error::Command);
    };
    let mut bytes = Vec::new();
    let result = out.take(READ_LIMIT as u64 + 1).read_to_end(&mut bytes);
    if result.is_err() || bytes.len() > READ_LIMIT {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Error::Status);
    }
    if !child.wait().map_err(|_| Error::Command)?.success() {
        return Err(Error::Status);
    }
    Ok(bytes)
}
pub(super) fn lines(root: &Path, args: &[&str]) -> Result<Vec<String>, Error> {
    let bytes = read(root, args)?;
    Ok(std::str::from_utf8(&bytes)
        .map_err(|_| Error::Status)?
        .lines()
        .map(str::to_owned)
        .collect())
}
pub(super) fn one(root: &Path, args: &[&str]) -> Result<String, Error> {
    let l = lines(root, args)?;
    if l.len() != 1 {
        return Err(Error::Status);
    }
    l.into_iter().next().ok_or(Error::Status)
}
pub(super) fn commit_id(root: &Path, reference: &str) -> Result<String, Error> {
    let id = one(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ],
    )?;
    if !valid_oid(&id) {
        return Err(Error::Invalid);
    }
    Ok(id)
}
pub(super) fn valid_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}
pub(super) fn refs(root: &Path, prefix: &str) -> Result<Vec<String>, Error> {
    lines(
        root,
        &["for-each-ref", "--format=%(refname:strip=2)", prefix],
    )
}
