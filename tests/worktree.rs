//! Compare gix observations with states constructed by Git in a disposable home.
mod common;
use bd_git::Comparison;
use common::path;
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
    assert!(bd_git::inspect(root, 0).is_err());
    git(root, &["init", "-q", "-b", "main"]);
    let status = bd_git::inspect(root, 0).unwrap().status;
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert!(status.head.is_none());
    fs::write(root.join("sample"), "before").unwrap();
    assert_eq!(bd_git::inspect(root, 0).unwrap().status.worktree, 1);
    git(root, &["add", "sample"]);
    let index = fs::read(root.join(".git/index")).unwrap();
    fs::write(root.join("sample"), "after edit").unwrap();
    let status = bd_git::inspect(root, 0).unwrap().status;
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
    let status = bd_git::inspect(root, 0).unwrap().status;
    assert!(status.branch.is_none() && status.head.is_some());
    assert_eq!((status.staged, status.worktree), (0, 1));
}

#[test]
fn inspection_diffs_in_place_and_stages_files() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    git(root, &["init", "-q", "-b", "main"]);
    fs::write(root.join("note.md"), "# Title\nHello world\n").unwrap();
    bd_git::stage(root, &path("note.md")).unwrap();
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
    let snap = bd_git::inspect(root, 10).unwrap();
    assert_eq!(snap.status.branch.as_deref(), Some("main"));
    assert_eq!(snap.files.len(), 1);
    assert_eq!(snap.files[0].path, "note.md");
    assert_eq!(snap.files[0].worktree, Some(bd_git::ChangeKind::Modified));
    assert_eq!(snap.branches.len(), 1);
    assert!(snap.branches[0].current);
    assert_eq!(snap.commits.len(), 1);
    assert_eq!(snap.commits[0].summary, "Initial commit");

    let diff = bd_git::diff_file(root, &path("note.md"), Comparison::Worktree, 2).unwrap();
    assert_eq!(diff.additions, 1);
    assert_eq!(diff.deletions, 1);
    assert!(
        diff.hunks[0]
            .lines
            .iter()
            .any(|l| l.kind == bd_git::LineKind::Modified)
    );

    bd_git::stage(root, &path("note.md")).unwrap();
    let staged_diff = bd_git::diff_file(root, &path("note.md"), Comparison::Staged, 2).unwrap();
    assert_eq!(staged_diff.additions, 1);
    bd_git::unstage(root, &path("note.md")).unwrap();
    assert_eq!(bd_git::inspect(root, 0).unwrap().status.staged, 0);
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
    bd_git::stage(root, &path("multi.txt")).unwrap();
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
    let diff = bd_git::diff_file(root, &path("multi.txt"), Comparison::Worktree, 1).unwrap();
    assert_eq!(diff.hunks.len(), 2);

    // Stage only hunk 0: hunk 0 becomes staged, hunk 1 remains unstaged.
    bd_git::stage_hunk(root, &diff, 0).unwrap();
    let staged = bd_git::diff_file(root, &path("multi.txt"), Comparison::Staged, 1).unwrap();
    let remaining = bd_git::diff_file(root, &path("multi.txt"), Comparison::Worktree, 1).unwrap();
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
    bd_git::stage(root, &path("a.txt")).unwrap();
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
    bd_git::stage(root, &path("a.txt")).unwrap();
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
    let snap = bd_git::inspect(root, 10).unwrap();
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

#[test]
fn large_files_and_links_are_shown_as_what_they_are() {
    use std::os::unix::fs::symlink;
    let folder = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = folder.path();
    git(root, &["init", "-q", "-b", "main"]);
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/note"), "tracked\n").unwrap();
    git(root, &["add", "nested/note"]);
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
    fs::remove_file(root.join("nested/note")).unwrap();
    let deletion = bd_git::diff_file(root, &path("nested/note"), Comparison::Worktree, 2).unwrap();
    assert_eq!(deletion.deletions, 1);
    assert_eq!(deletion.additions, 0);
    fs::write(root.join("nested/note"), vec![b'x'; 9 * 1024 * 1024]).unwrap();
    let large = bd_git::diff_file(root, &path("nested/note"), Comparison::Worktree, 2).unwrap();
    assert!(large.oversized && large.hunks.is_empty() && !large.has_separate_hunks());
    let before = fs::read(root.join(".git/index")).unwrap();
    assert_eq!(
        bd_git::stage_hunk(root, &deletion, 0),
        Err(bd_git::Error::Stale)
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), before);
    fs::remove_file(root.join("nested/note")).unwrap();
    fs::write(outside.path().join("note"), "outside\n").unwrap();
    symlink(outside.path().join("note"), root.join("nested/note")).unwrap();
    // The link itself is compared, never the file it points to.
    let link = bd_git::diff_file(root, &path("nested/note"), Comparison::Worktree, 2).unwrap();
    assert_eq!(link.change, Some(bd_git::ChangeKind::TypeChanged));
    assert!(!format!("{link:?}").contains("outside\\n"));
    fs::remove_file(root.join("nested/note")).unwrap();
    fs::remove_dir(root.join("nested")).unwrap();
    symlink(outside.path(), root.join("nested")).unwrap();
    let hidden = bd_git::diff_file(root, &path("nested/note"), Comparison::Worktree, 2).unwrap();
    assert_eq!(hidden.change, Some(bd_git::ChangeKind::Deleted));
    assert_eq!(fs::read(outside.path().join("note")).unwrap(), b"outside\n");
}

#[test]
fn unstaged_diff_uses_index_and_rejects_corrupt_index() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    git(root, &["init", "-q", "-b", "main"]);
    fs::write(root.join("note"), "original\n").unwrap();
    git(root, &["add", "note"]);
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
    git(root, &["rm", "--cached", "-q", "note"]);
    let diff = bd_git::diff_file(root, &path("note"), Comparison::Worktree, 2).unwrap();
    assert_eq!((diff.additions, diff.deletions), (1, 0));
    fs::write(root.join(".git/index"), b"corrupt index fixture").unwrap();
    assert_eq!(
        bd_git::diff_file(root, &path("note"), Comparison::Worktree, 2),
        Err(bd_git::Error::Status)
    );
    assert_eq!(
        bd_git::diff_file(root, &path("note"), Comparison::Staged, 2),
        Err(bd_git::Error::Status)
    );
}

#[test]
fn selected_path_mutation_does_not_expand_glob_or_magic() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    git(root, &["init", "-q", "-b", "main"]);
    fs::write(root.join("one*"), "selected").unwrap();
    fs::write(root.join("one-other"), "not selected").unwrap();
    fs::write(root.join(":(glob)*"), "magic-looking filename").unwrap();
    bd_git::stage(root, &path("one*")).unwrap();
    let snapshot = bd_git::inspect(root, 1).unwrap();
    assert_eq!(snapshot.status.staged, 1);
    assert!(
        snapshot
            .files
            .iter()
            .any(|f| f.path == "one*" && f.staged.is_some())
    );
    assert!(
        snapshot
            .files
            .iter()
            .any(|f| f.path == "one-other" && f.staged.is_none())
    );
    bd_git::stage(root, &path(":(glob)*")).unwrap();
    let snapshot = bd_git::inspect(root, 1).unwrap();
    assert_eq!(snapshot.status.staged, 2);
    assert!(
        snapshot
            .files
            .iter()
            .any(|f| f.path == "one-other" && f.staged.is_none())
    );
}

#[test]
fn a_commit_with_many_files_lists_all_of_them() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    git(root, &["init", "-q", "-b", "main"]);
    for i in 0..2001 {
        fs::write(root.join(format!("file-{i:04}")), "fixture").unwrap();
    }
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Large tree",
        ],
    );
    let head = bd_git::inspect(root, 0).unwrap().status.head.unwrap();
    assert_eq!(bd_git::diff_commit(root, &head, 3).unwrap().len(), 2001);
}

/// A reader of `report` must see exactly what Git prints for the same command,
/// including from a subdirectory and when Git refuses.
#[test]
fn reports_match_git_output_and_errors() {
    use bd_git::report::{self, Limits, ReportError};
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let limits = Limits {
        max_bytes: 12288,
        timeout: std::time::Duration::from_secs(5),
    };
    let outside = report::status(root, limits, || false).unwrap_err();
    assert!(matches!(outside, ReportError::Failed(line) if line.contains("not a git repository")));
    git(root, &["init", "-q", "-b", "main"]);
    fs::create_dir(root.join("sub")).unwrap();
    for name in ["top.txt", "sub/café.txt"] {
        fs::write(root.join(name), "one\n").unwrap();
    }
    git(root, &["add", "."]);
    for name in ["top.txt", "sub/café.txt"] {
        fs::write(root.join(name), "one\ntwo\n").unwrap();
    }
    fs::write(root.join("new"), "x").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    for directory in [root.to_owned(), root.join("sub")] {
        let printed = |args: &[&str]| {
            let output = Command::new("git")
                .env("GIT_OPTIONAL_LOCKS", "0")
                .current_dir(&directory)
                .args(args)
                .output()
                .unwrap();
            String::from_utf8(output.stdout).unwrap()
        };
        let status = report::status(&directory, limits, || false).unwrap();
        assert_eq!(status.text, printed(&["status", "--short", "--branch"]));
        assert!(!status.truncated);
        for (comparison, flag) in [
            (Comparison::Worktree, None),
            (Comparison::Staged, Some("--staged")),
        ] {
            for path in [None, Some("top.txt"), Some("café.txt")] {
                let mut args = vec!["diff", "--no-ext-diff", "--no-textconv"];
                args.extend(flag);
                if let Some(path) = path {
                    args.extend(["--", path]);
                }
                let diff = report::diff(&directory, comparison, path, limits, || false).unwrap();
                assert_eq!(diff.text, printed(&args));
            }
        }
    }
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}
