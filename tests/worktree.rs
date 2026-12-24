//! Compare gix observations with states constructed by Git in a disposable home.
use std::{fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(root)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn follows_external_git_without_staging() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    assert!(bd_git::inspect(root).is_err());
    git(root, &["init", "-q", "-b", "main"]);
    let status = bd_git::inspect(root).unwrap();
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert!(status.head.is_none());
    fs::write(root.join("sample"), "before").unwrap();
    assert_eq!(bd_git::inspect(root).unwrap().worktree, 1);
    git(root, &["add", "sample"]);
    let index = fs::read(root.join(".git/index")).unwrap();
    fs::write(root.join("sample"), "after edit").unwrap();
    let status = bd_git::inspect(root).unwrap();
    assert_eq!((status.staged, status.worktree), (1, 1));
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    git(
        root,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Seed",
        ],
    );
    git(root, &["checkout", "-q", "--detach"]);
    let status = bd_git::inspect(root).unwrap();
    assert!(status.branch.is_none() && status.head.is_some());
    assert_eq!((status.staged, status.worktree), (0, 1));
}
