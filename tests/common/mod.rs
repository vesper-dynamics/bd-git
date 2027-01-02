//! Disposable repositories. Nothing outside a temporary folder is read or written.
#![allow(dead_code)]
use bd_git::{
    Error, Execution, Prompts, RepoPath,
    workflow::{self, Operation},
};
use std::{fmt::Debug, fs, path::Path, process::Command};

pub fn output(root: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {error}");
    out.stdout
}

pub fn git(root: &Path, args: &[&str]) -> String {
    String::from_utf8(output(root, args)).unwrap().trim().into()
}

/// Local settings, so that results do not depend on the person running tests.
pub fn configure(root: &Path) {
    for (key, value) in [
        ("user.name", "Fixture"),
        ("user.email", "fixture@example.invalid"),
        ("commit.gpgsign", "false"),
        ("tag.gpgsign", "false"),
        ("core.hooksPath", "/dev/null"),
        ("core.excludesFile", "/dev/null"),
        ("core.autocrlf", "false"),
    ] {
        git(root, &["config", key, value]);
    }
}

pub fn setup(root: &Path) {
    git(root, &["init", "-q", "-b", "main"]);
    configure(root);
    write_commit(root, "file.txt", "base\n", "Base");
}

/// A repository and a bare remote seeded by fetching the same branch.
pub fn with_remote(temp: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let (origin, root) = (temp.join("origin.git"), temp.join("work"));
    fs::create_dir(&origin).unwrap();
    fs::create_dir(&root).unwrap();
    git(&origin, &["init", "--bare", "-q", "-b", "main"]);
    setup(&root);
    git(
        &root,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(
        &origin,
        &["fetch", "-q", root.to_str().unwrap(), "main:main"],
    );
    git(&root, &["fetch", "-q", "origin"]);
    git(&root, &["branch", "-u", "origin/main"]);
    (origin, root)
}

pub fn path(name: &str) -> RepoPath {
    name.try_into().unwrap()
}

pub fn execute(root: &Path, operation: Operation) -> Result<(), Error> {
    workflow::prepare(root, operation)?.execute(&mut Execution::new(Prompts::Never))
}

pub fn write_commit(root: &Path, file: &str, content: &str, message: &str) -> String {
    fs::write(root.join(file), content).unwrap();
    git(root, &["add", "--", file]);
    git(root, &["commit", "-qm", message]);
    git(root, &["rev-parse", "HEAD"])
}

pub fn fetch(remote: &str) -> Operation {
    Operation::Fetch {
        remote: remote.into(),
        prune: false,
    }
}

pub fn stash() -> Operation {
    Operation::StashSave {
        message: None,
        untracked: false,
    }
}

pub fn delete(name: &str) -> Operation {
    Operation::DeleteBranch {
        name: name.into(),
        unmerged: false,
    }
}

pub fn failed<T: Debug>(result: Result<T, Error>) {
    assert!(
        matches!(&result, Err(Error::Command(text)) if !text.is_empty()),
        "{result:?}"
    );
}

pub fn stopped<T: Debug>(result: Result<T, Error>) {
    assert!(
        matches!(&result, Err(Error::Stopped(text)) if !text.is_empty()),
        "{result:?}"
    );
}

pub fn refused<T: Debug>(result: Result<T, Error>) {
    assert!(matches!(result, Err(Error::Refused(_))), "{result:?}");
}
