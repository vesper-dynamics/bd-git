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

#[test]
fn inspect_full_diffs_in_place_and_stages_files() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    git(root, &["init", "-q", "-b", "main"]);
    fs::write(root.join("note.md"), "# Title\nHello world\n").unwrap();
    bd_git::stage(root, "note.md").unwrap();
    git(
        root,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Initial commit",
        ],
    );

    fs::write(root.join("note.md"), "# Title\nHello spool\n").unwrap();
    let snap = bd_git::inspect_full(root, 10).unwrap();
    assert_eq!(snap.status.branch.as_deref(), Some("main"));
    assert_eq!(snap.files.len(), 1);
    assert_eq!(snap.files[0].path, "note.md");
    assert_eq!(snap.files[0].worktree, Some(bd_git::ChangeKind::Modified));
    assert_eq!(snap.branches.len(), 1);
    assert!(snap.branches[0].current);
    assert_eq!(snap.commits.len(), 1);
    assert_eq!(snap.commits[0].summary, "Initial commit");

    let diff = bd_git::diff_file(root, "note.md", false, 2).unwrap();
    assert_eq!(diff.additions, 1);
    assert_eq!(diff.deletions, 1);
    assert!(
        diff.hunks[0]
            .lines
            .iter()
            .any(|l| l.kind == bd_git::LineKind::Modified)
    );

    bd_git::stage(root, "note.md").unwrap();
    let staged_diff = bd_git::diff_file(root, "note.md", true, 2).unwrap();
    assert_eq!(staged_diff.additions, 1);
    bd_git::unstage(root, "note.md").unwrap();
    assert_eq!(bd_git::inspect(root).unwrap().staged, 0);
}

#[test]
fn stages_single_hunk_and_rejects_stale_disk_edits() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    git(root, &["init", "-q", "-b", "main"]);
    let base = (1..=20)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(root.join("multi.txt"), &base).unwrap();
    bd_git::stage(root, "multi.txt").unwrap();
    git(
        root,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Base",
        ],
    );

    // Edit line 2 and line 19 to produce two separate hunks.
    let edited = base
        .replace("line 2\n", "line TWO\n")
        .replace("line 19\n", "line NINETEEN\n");
    fs::write(root.join("multi.txt"), &edited).unwrap();
    let diff = bd_git::diff_file(root, "multi.txt", false, 1).unwrap();
    assert_eq!(diff.hunks.len(), 2);

    // Stage only hunk 0: hunk 0 becomes staged, hunk 1 remains unstaged.
    bd_git::stage_hunk(root, &diff, 0).unwrap();
    let staged = bd_git::diff_file(root, "multi.txt", true, 1).unwrap();
    let remaining = bd_git::diff_file(root, "multi.txt", false, 1).unwrap();
    assert_eq!(staged.hunks.len(), 1);
    assert_eq!(remaining.hunks.len(), 1);

    // Modify the file on disk while holding the now-stale `remaining` diff.
    let index_before = fs::read(root.join(".git/index")).unwrap();
    fs::write(
        root.join("multi.txt"),
        edited.replace("line 10\n", "line TEN\n"),
    )
    .unwrap();
    assert_eq!(
        bd_git::stage_hunk(root, &remaining, 0),
        Err(bd_git::Error::Stale)
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index_before);
}

#[test]
fn diffs_commits_in_place() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    git(root, &["init", "-q", "-b", "main"]);
    fs::write(root.join("a.txt"), "hello world\n").unwrap();
    bd_git::stage(root, "a.txt").unwrap();
    git(
        root,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "First",
        ],
    );
    fs::write(root.join("a.txt"), "hello spool\n").unwrap();
    bd_git::stage(root, "a.txt").unwrap();
    git(
        root,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Second",
        ],
    );
    let snap = bd_git::inspect_full(root, 10).unwrap();
    assert_eq!(snap.commits.len(), 2);
    let diffs = bd_git::diff_commit(root, &snap.commits[0].id, 2).unwrap();
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].path, "a.txt");
    assert!(
        diffs[0].hunks[0]
            .lines
            .iter()
            .any(|l| l.kind == bd_git::LineKind::Modified)
    );
}
