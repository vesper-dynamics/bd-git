//! Making a repository: a new one, or a copy of another.
use crate::{
    Error, Execution,
    process::{self, Run, run},
    refs::check_name,
    repository::open_trusted,
};
use std::{
    ffi::OsString,
    fmt, fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

/// Where a repository comes from. It may contain a password, so showing or
/// debugging it hides everything before the `@`.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteUrl(OsString);

impl RemoteUrl {
    /// Accept a URL, `host:path` or local path that cannot be read as an option.
    pub fn new(url: impl Into<OsString>) -> Result<Self, Error> {
        let url = url.into();
        let bytes = url.as_encoded_bytes();
        if bytes.is_empty() || bytes[0] == b'-' || bytes.iter().any(u8::is_ascii_control) {
            return Err(Error::refused("Enter a repository URL or path."));
        }
        // Git's own rule: "helper::address" runs a program named by the address.
        let helper = url
            .to_string_lossy()
            .split_once("::")
            .is_some_and(|(name, _)| {
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric())
            });
        if helper {
            return Err(Error::refused(
                "Addresses that run a helper program are not supported.",
            ));
        }
        Ok(Self(url))
    }

    pub(crate) fn as_os_string(&self) -> OsString {
        self.0.clone()
    }

    /// The folder name Git would choose for a clone.
    pub fn folder_name(&self) -> Option<String> {
        let text = self.0.to_str()?.trim_end_matches('/');
        let text = text.strip_suffix("/.git").unwrap_or(text);
        let name = text.rsplit(['/', ':']).next()?;
        let name = name.strip_suffix(".git").unwrap_or(name);
        (!name.is_empty() && name != "." && name != "..").then(|| name.to_owned())
    }
}

impl fmt::Display for RemoteUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&process::redact(&crate::path::escape(
            self.0.as_encoded_bytes(),
        )))
    }
}

impl fmt::Debug for RemoteUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{self}\"")
    }
}

/// Start an empty repository in `directory`, creating the folder if needed.
/// Existing files stay and become untracked. An existing repository, or a
/// folder inside another worktree's `.git`, is refused.
pub fn init(directory: &Path, branch: &str) -> Result<PathBuf, Error> {
    check_name(branch)?;
    if fs::symlink_metadata(directory.join(".git")).is_ok() {
        return Err(Error::refused("This folder already is a repository."));
    }
    fs::create_dir_all(directory).map_err(|e| folder(directory, &e))?;
    let option = format!("--initial-branch={branch}");
    process::write(directory, &["init", "--quiet", &option], b"", None)?;
    open_trusted(directory).map(|(root, _)| root)
}

/// What to clone, and where to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloneOptions {
    /// Repository to copy.
    pub url: RemoteUrl,
    /// Folder to create. It must not exist yet, or be empty.
    pub directory: PathBuf,
    /// Branch to check out instead of the remote's default.
    pub branch: Option<String>,
}

/// Copy a repository and return the new worktree root.
///
/// The copy is made in a new folder beside the destination and takes its name
/// only once complete. After a failure or a stop that new folder is removed,
/// and nothing at the destination is ever touched.
pub fn clone(options: &CloneOptions, execution: &mut Execution<'_>) -> Result<PathBuf, Error> {
    let directory = std::path::absolute(&options.directory).map_err(|_| Error::Invalid)?;
    let (Some(parent), Some(name)) = (directory.parent(), directory.file_name()) else {
        return Err(Error::Invalid);
    };
    vacant(&directory)?;
    fs::create_dir_all(parent).map_err(|e| folder(parent, &e))?;
    let partial = Partial::create(parent, name)?;
    let mut args: Vec<OsString> = ["clone", "--progress"].map(OsString::from).to_vec();
    if let Some(branch) = &options.branch {
        check_name(branch)?;
        args.push(format!("--branch={branch}").into());
    }
    let url = options.url.as_os_string();
    args.extend(["--".into(), url, partial.0.clone().into()]);
    let step = Run {
        index: None,
        args: &args,
        input: None,
        cancellable: true,
    };
    // A relative source is relative to the caller, as on the command line.
    let here = std::env::current_dir().map_err(|_| Error::Open)?;
    execution.check()?;
    run(&here, &step, execution)?;
    execution.check()?;
    // Renaming replaces nothing but an empty folder.
    fs::rename(&partial.0, &directory).map_err(|error| match vacant(&directory) {
        Err(taken) => taken,
        Ok(()) => folder(&directory, &error),
    })?;
    open_trusted(&directory).map(|(root, _)| root)
}

fn vacant(directory: &Path) -> Result<(), Error> {
    let taken = || {
        Error::refused(format!(
            "{} already exists and is not empty.",
            directory.display()
        ))
    };
    match fs::symlink_metadata(directory) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(metadata) if metadata.is_dir() => {
            let empty = fs::read_dir(directory).is_ok_and(|mut entries| entries.next().is_none());
            if empty { Ok(()) } else { Err(taken()) }
        }
        _ => Err(taken()),
    }
}

fn folder(path: &Path, error: &io::Error) -> Error {
    Error::refused(format!("{}: {error}", path.display()))
}

/// A folder this clone created itself, removed unless it was renamed away.
struct Partial(PathBuf);

impl Partial {
    fn create(parent: &Path, name: &std::ffi::OsStr) -> Result<Self, Error> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..100 {
            let mut hidden = OsString::from(".");
            hidden.push(name);
            hidden.push(format!(
                ".clone-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let path = parent.join(hidden);
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(folder(parent, &e)),
            }
        }
        Err(Error::refused("No free folder name for the copy."))
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_hide_passwords_and_refuse_options_and_helpers() {
        let url = RemoteUrl::new("https://me:secret@host/team/app.git").unwrap();
        assert_eq!(
            format!("{url} {url:?}"),
            "https://…@host/team/app.git \"https://…@host/team/app.git\""
        );
        assert_eq!(url.folder_name().as_deref(), Some("app"));
        assert_eq!(
            RemoteUrl::new("host:app").unwrap().folder_name().as_deref(),
            Some("app")
        );
        for bad in ["", "--upload-pack=x", "ext::sh -c x", "a\nb"] {
            assert!(RemoteUrl::new(bad).is_err(), "{bad}");
        }
    }
}
