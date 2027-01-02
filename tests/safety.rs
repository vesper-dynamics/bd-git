//! Work must survive every operation, failure and change of mind.
mod common;
use bd_git::{
    ChangeKind, Comparison, Error, Execution, HistoryOptions, Prompts, RepoPath, diff_commit,
    diff_file, inspect, stage, stage_all, stage_hunk, unstage, unstage_all,
    workflow::{
        ConflictSide, Integration, Operation, PullMode, Recovery, RecoveryKind, Risk, catalog,
        prepare,
    },
};
use common::*;
use std::{ffi::OsStr, fs, os::unix::ffi::OsStrExt, path::Path};

fn read(root: &Path, name: &str) -> String {
    fs::read_to_string(root.join(name)).unwrap()
}

fn recoveries(root: &Path) -> Vec<Recovery> {
    catalog(root).unwrap().recoveries
}

/// A merge of `topic` into `main` that stops on `file.txt`.
fn conflicted(root: &Path) {
    setup(root);
    git(root, &["switch", "-qc", "topic"]);
    write_commit(root, "file.txt", "topic\n", "Topic");
    git(root, &["switch", "-q", "main"]);
    write_commit(root, "file.txt", "main\n", "Main");
    stopped(execute(root, Operation::Merge("topic".into())));
}

#[test]
fn every_path_git_can_hold_works_everywhere() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let names: [&[u8]; 9] = [
        b"caf\xe9 \xff",
        b"tab\there",
        b"new\nline",
        b"quote\"back\\slash",
        b" lead and trail ",
        b"-rf",
        b"*",
        b":(top)x",
        b"dir/\xfe/deep",
    ];
    fs::create_dir_all(root.join("dir").join(OsStr::from_bytes(b"\xfe"))).unwrap();
    let paths: Vec<RepoPath> = names
        .iter()
        .map(|name| RepoPath::new(*name).unwrap())
        .collect();
    for path in &paths {
        fs::write(root.join(path), "one\ntwo\n").unwrap();
    }
    for path in &paths {
        let new = diff_file(root, path, Comparison::Worktree, 3).unwrap();
        assert_eq!(
            (new.additions, new.change),
            (2, Some(ChangeKind::Untracked)),
            "{path}"
        );
        stage_hunk(root, &new, 0).unwrap();
        assert_eq!(
            inspect(root, 0).unwrap().get(path).unwrap().staged,
            Some(ChangeKind::Added)
        );
        unstage(root, path).unwrap();
        stage(root, path).unwrap();
    }
    execute(root, Operation::Commit("Odd names".into())).unwrap();
    let head = git(root, &["rev-parse", "HEAD"]);
    let listed: Vec<RepoPath> = diff_commit(root, &head, 3)
        .unwrap()
        .into_iter()
        .map(|d| d.path)
        .collect();
    assert_eq!(listed.len(), paths.len());
    for path in &paths {
        assert!(listed.contains(path), "{path}");
        fs::write(root.join(path), "one\nTWO\n").unwrap();
        let diff = diff_file(root, path, Comparison::Worktree, 3).unwrap();
        stage_hunk(root, &diff, 0).unwrap();
        let staged = diff_file(root, path, Comparison::Staged, 3).unwrap();
        bd_git::unstage_hunk(root, &staged, 0).unwrap();
        execute(root, Operation::DiscardHunk(Box::new(diff), 0)).unwrap();
        assert_eq!(fs::read(root.join(path)).unwrap(), b"one\ntwo\n", "{path}");
        fs::write(root.join(path), "gone\n").unwrap();
        execute(root, Operation::Discard(path.clone())).unwrap();
        assert_eq!(fs::read(root.join(path)).unwrap(), b"one\ntwo\n", "{path}");
        let options = HistoryOptions {
            path: Some(path.clone()),
            ..HistoryOptions::new(9)
        };
        assert_eq!(bd_git::history(root, &options).unwrap().len(), 1, "{path}");
        // Nothing shown to a person may break a line or a terminal.
        assert!(!path.to_string().chars().any(char::is_control));
    }
    assert!(catalog(root).unwrap().clean);
}

#[test]
fn hunks_keep_line_endings_encodings_and_missing_newlines() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let cases: [(&str, &[u8], &[u8]); 7] = [
        ("crlf", b"a\r\nb\r\nc\r\n", b"a\r\nB\r\nc\r\n"),
        ("to-crlf", b"a\nb\nc\n", b"a\r\nb\r\nc\r\n"),
        ("latin", b"a\ncaf\xe9\nc\n", b"a\ncaf\xe8\nc\n"),
        ("lose-newline", b"a\nb\n", b"a\nb"),
        ("gain-newline", b"a\nb", b"a\nb\n"),
        ("empty-lines", b"\n\nx\n\n", b"\n\ny\n\n"),
        ("dashes", b"-- a\n++ b\n@@ c\n", b"-- x\n++ y\n@@ z\n"),
    ];
    for (name, old, _) in cases {
        fs::write(root.join(name), old).unwrap();
    }
    stage_all(root).unwrap();
    execute(root, Operation::Commit("Seed".into())).unwrap();
    for context in [0, 3] {
        for (name, old, new) in cases {
            let file = path(name);
            fs::write(root.join(name), new).unwrap();
            loop {
                let diff = diff_file(root, &file, Comparison::Worktree, context).unwrap();
                if diff.hunks.is_empty() {
                    break;
                }
                assert!(diff.additions + diff.deletions > 0, "{name}: {diff:?}");
                stage_hunk(root, &diff, 0).unwrap();
            }
            assert_eq!(output(root, &["show", &format!(":{name}")]), new, "{name}");
            loop {
                let diff = diff_file(root, &file, Comparison::Staged, context).unwrap();
                if diff.hunks.is_empty() {
                    break;
                }
                bd_git::unstage_hunk(root, &diff, 0).unwrap();
            }
            assert_eq!(output(root, &["show", &format!(":{name}")]), old, "{name}");
            assert_eq!(fs::read(root.join(name)).unwrap(), new, "{name}");
            loop {
                let diff = diff_file(root, &file, Comparison::Worktree, context).unwrap();
                if diff.hunks.is_empty() {
                    break;
                }
                execute(root, Operation::DiscardHunk(Box::new(diff), 0)).unwrap();
            }
            assert_eq!(fs::read(root.join(name)).unwrap(), old, "{name}");
        }
    }
    let diff = {
        fs::write(root.join("crlf"), b"a\r\nB\r\nc\r\n").unwrap();
        diff_file(root, &path("crlf"), Comparison::Worktree, 3).unwrap()
    };
    let shown: String = diff.hunks[0].lines[0]
        .spans
        .iter()
        .map(|s| s.display())
        .collect();
    assert_eq!(shown, "a");
}

#[test]
fn binary_mode_link_rename_and_empty_changes_are_described_and_staged_whole() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let text = (0..30).map(|i| format!("line {i}\n")).collect::<String>();
    for (name, bytes) in [
        ("data", &b"a\0b"[..]),
        ("tool", b"run\n"),
        ("kind", b"x\n"),
        ("old", text.as_bytes()),
    ] {
        fs::write(root.join(name), bytes).unwrap();
    }
    stage_all(root).unwrap();
    execute(root, Operation::Commit("Seed".into())).unwrap();
    fs::write(root.join("data"), b"a\0c").unwrap();
    fs::set_permissions(
        root.join("tool"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    stage(root, &path("tool")).unwrap();
    fs::remove_file(root.join("kind")).unwrap();
    std::os::unix::fs::symlink("data", root.join("kind")).unwrap();
    git(root, &["mv", "old", "new"]);
    fs::write(root.join("empty"), "").unwrap();

    let data = diff_file(root, &path("data"), Comparison::Worktree, 3).unwrap();
    assert!(data.binary && !data.has_separate_hunks());
    assert_eq!(data.note().unwrap(), "Binary file changed.");
    fs::write(root.join("data"), b"a\0d").unwrap();
    assert_ne!(
        diff_file(root, &path("data"), Comparison::Worktree, 3).unwrap(),
        data
    );
    let tool = diff_file(root, &path("tool"), Comparison::Staged, 3).unwrap();
    assert_eq!(tool.modes, Some(("100644".into(), "100755".into())));
    let kind = diff_file(root, &path("kind"), Comparison::Worktree, 3).unwrap();
    assert_eq!(
        (kind.change, kind.has_separate_hunks()),
        (Some(ChangeKind::TypeChanged), false)
    );
    refused(stage_hunk(root, &kind, 0));
    let renamed = diff_file(root, &path("new"), Comparison::Staged, 3).unwrap();
    assert_eq!(
        (renamed.change, renamed.original),
        (Some(ChangeKind::Renamed), Some(path("old")))
    );
    let empty = diff_file(root, &path("empty"), Comparison::Worktree, 3).unwrap();
    assert_eq!(empty.note().unwrap(), "Empty file added.");

    // Both names of a rename leave the index together.
    unstage(root, &path("new")).unwrap();
    let files = inspect(root, 0).unwrap().files;
    assert!(
        !files
            .iter()
            .any(|f| f.staged.is_some() && f.path != path("tool"))
    );
    stage_all(root).unwrap();
    execute(root, Operation::Commit("All kinds".into())).unwrap();
    let all = diff_commit(root, &git(root, &["rev-parse", "HEAD"]), 3).unwrap();
    assert_eq!(all.len(), 5, "{all:#?}");
    // Going back restores binary bytes and the link.
    execute(root, Operation::Revert(git(root, &["rev-parse", "HEAD"]))).unwrap();
    assert_eq!(fs::read(root.join("data")).unwrap(), b"a\0b");
    assert!(fs::symlink_metadata(root.join("kind")).unwrap().is_file());
}

#[test]
fn a_reviewed_hunk_is_refused_after_any_change() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    fs::write(root.join("file.txt"), "one\n").unwrap();
    let file = path("file.txt");
    let diff = diff_file(root, &file, Comparison::Worktree, 3).unwrap();
    let discard = prepare(root, Operation::DiscardHunk(Box::new(diff.clone()), 0)).unwrap();
    // The same disk content, but another staged version underneath.
    fs::write(root.join("file.txt"), "two\n").unwrap();
    stage(root, &file).unwrap();
    fs::write(root.join("file.txt"), "one\n").unwrap();
    assert_eq!(stage_hunk(root, &diff, 0), Err(Error::Stale));
    assert_eq!(
        discard.execute(&mut Execution::new(Prompts::Never)),
        Err(Error::Stale)
    );
    assert_eq!(read(root, "file.txt"), "one\n");
    assert!(recoveries(root).is_empty());
}

#[test]
fn discarded_work_can_be_restored_beside_other_edits() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    write_commit(root, "other.txt", "other\n", "Other");
    fs::write(root.join("file.txt"), "staged\n").unwrap();
    stage(root, &path("file.txt")).unwrap();
    fs::write(root.join("file.txt"), "precious\n").unwrap();
    fs::write(root.join("other.txt"), "also edited\n").unwrap();
    let review = prepare(root, Operation::Discard(path("file.txt"))).unwrap();
    assert_eq!(review.risk(), Risk::Removes);
    review.execute(&mut Execution::new(Prompts::Never)).unwrap();
    assert_eq!(read(root, "file.txt"), "staged\n");
    let kept = recoveries(root).remove(0);
    assert_eq!(kept.kind, RecoveryKind::Changes);
    assert_eq!(
        output(root, &["show", &format!("{}:file.txt", kept.id)]),
        b"precious\n"
    );
    git(root, &["restore", "--staged", "--worktree", "file.txt"]);
    git(root, &["gc", "-q", "--prune=now"]);
    execute(root, Operation::Restore(kept.clone())).ok();
    assert!(read(root, "file.txt").contains("precious"));
    assert_eq!(read(root, "other.txt"), "also edited\n");
    execute(root, Operation::Forget(kept.clone())).unwrap();
    assert_eq!(prepare(root, Operation::Forget(kept)), Err(Error::Stale));
}

#[test]
fn a_staged_version_that_exists_nowhere_else_is_kept() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let only = |id: &str| output(root, &["show", &format!("{id}:file.txt")]);
    for (number, act) in [
        &(|| unstage(root, &path("file.txt"))) as &dyn Fn() -> Result<(), Error>,
        &|| unstage_all(root),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("only staged {number}\n");
        fs::write(root.join("file.txt"), &text).unwrap();
        stage(root, &path("file.txt")).unwrap();
        fs::write(root.join("file.txt"), "on disk\n").unwrap();
        act().unwrap();
        assert_eq!(read(root, "file.txt"), "on disk\n");
        assert_eq!(only(&recoveries(root)[0].id), text.as_bytes());
    }
    fs::write(root.join("file.txt"), "last copy\n").unwrap();
    stage_all(root).unwrap();
    fs::remove_file(root.join("file.txt")).unwrap();
    stage_all(root).unwrap();
    assert_eq!(only(&recoveries(root)[0].id), b"last copy\n");
    assert_eq!(recoveries(root).len(), 3);
}

#[test]
fn files_git_does_not_track_are_never_overwritten() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    write_commit(root, ".gitignore", "secret\n", "Ignore");
    git(root, &["switch", "-qc", "topic"]);
    fs::write(root.join("secret"), "theirs\n").unwrap();
    git(root, &["add", "-f", "secret"]);
    git(root, &["commit", "-qm", "Add secret"]);
    let secret = git(root, &["rev-parse", "HEAD"]);
    git(root, &["switch", "-q", "main"]);
    for blocked in ["file", "folder"] {
        if blocked == "file" {
            fs::write(root.join("secret"), "mine\n").unwrap();
        } else {
            fs::remove_file(root.join("secret")).unwrap();
            fs::create_dir(root.join("secret")).unwrap();
            fs::write(root.join("secret/inside"), "mine\n").unwrap();
        }
        let before = git(root, &["rev-parse", "HEAD"]);
        for operation in [
            Operation::Merge("topic".into()),
            Operation::Rebase("topic".into()),
            Operation::SwitchBranch("topic".into()),
            Operation::SwitchCommit(secret.clone()),
            Operation::CherryPick(secret.clone()),
        ] {
            refused(execute(root, operation));
        }
        assert_eq!(git(root, &["rev-parse", "HEAD"]), before);
        let kept = if blocked == "file" {
            "secret"
        } else {
            "secret/inside"
        };
        assert_eq!(read(root, kept), "mine\n");
    }
    // A folder that took the place of a deleted tracked file.
    fs::remove_file(root.join("file.txt")).unwrap();
    fs::create_dir(root.join("file.txt")).unwrap();
    fs::write(root.join("file.txt/new"), "mine\n").unwrap();
    refused(execute(root, Operation::Discard(path("file.txt"))));
    assert_eq!(read(root, "file.txt/new"), "mine\n");
    fs::remove_dir_all(root.join("file.txt")).unwrap();
    git(root, &["restore", "file.txt"]);
    // A file whose deletion is staged, but that still exists with edits.
    git(root, &["rm", "-q", "--cached", "file.txt"]);
    fs::write(root.join("file.txt"), "mine\n").unwrap();
    refused(execute(root, stash()));
    assert_eq!(read(root, "file.txt"), "mine\n");
}

#[test]
fn an_untracked_file_does_not_block_a_merge() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    git(root, &["switch", "-qc", "topic"]);
    write_commit(root, "new.txt", "new\n", "New");
    git(root, &["switch", "-q", "main"]);
    fs::write(root.join("notes"), "mine\n").unwrap();
    execute(root, Operation::Merge("topic".into())).unwrap();
    assert_eq!(
        (read(root, "notes"), read(root, "new.txt")),
        ("mine\n".into(), "new\n".into())
    );
}

#[test]
fn switching_to_a_missing_branch_never_touches_a_file_of_that_name() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    fs::write(root.join("file.txt"), "edited\n").unwrap();
    refused(execute(root, Operation::SwitchBranch("file.txt".into())));
    assert_eq!(read(root, "file.txt"), "edited\n");
}

#[test]
fn aborting_keeps_conflict_resolutions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    conflicted(root);
    fs::write(root.join("file.txt"), "hard won\n").unwrap();
    execute(root, Operation::Abort).unwrap();
    assert_eq!(read(root, "file.txt"), "main\n");
    let kept = recoveries(root).remove(0);
    execute(root, Operation::Restore(kept)).unwrap();
    assert_eq!(read(root, "file.txt"), "hard won\n");
}

#[test]
fn conflict_versions_sides_markers_and_deletions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    conflicted(root);
    let file = path("file.txt");
    let found = bd_git::conflict(root, &file).unwrap();
    assert_eq!(
        (
            found.base.as_deref(),
            found.ours.as_deref(),
            found.theirs.as_deref()
        ),
        (
            Some(&b"base\n"[..]),
            Some(&b"main\n"[..]),
            Some(&b"topic\n"[..])
        )
    );
    assert!(found.has_markers() && found.text().is_some());
    let [ours, theirs, disk] = found.comparisons(3).map(|(_, diff)| diff);
    assert_eq!((ours.additions, theirs.additions), (1, 1));
    assert!(disk.additions > 1 && disk.comparison.is_none());
    let entry = inspect(root, 0).unwrap().files.remove(0);
    assert!(entry.is_conflicted());
    let shown = diff_file(root, &file, Comparison::Worktree, 3).unwrap();
    assert!(!shown.has_separate_hunks() && !shown.hunks.is_empty());
    refused(stage(root, &file));
    refused(stage_all(root));
    refused(unstage_all(root));
    let mark = |with_markers| Operation::MarkResolved {
        path: path("file.txt"),
        with_markers,
    };
    refused(execute(root, mark(false)));
    execute(root, mark(true)).unwrap();
    execute(root, Operation::Continue).unwrap();

    // Taking the side that deleted a file deletes it, after keeping a copy.
    git(root, &["switch", "-qc", "remover"]);
    git(root, &["rm", "-q", "file.txt"]);
    git(root, &["commit", "-qm", "Remove"]);
    git(root, &["switch", "-q", "main"]);
    write_commit(root, "file.txt", "edited again\n", "Edit");
    stopped(execute(root, Operation::Merge("remover".into())));
    fs::write(root.join("file.txt"), "unsaved thought\n").unwrap();
    let theirs = Operation::Resolve {
        path: file.clone(),
        side: ConflictSide::Theirs,
    };
    execute(root, theirs).unwrap();
    assert!(!root.join("file.txt").exists());
    let kept = &recoveries(root)[0];
    assert_eq!(
        output(root, &["show", &format!("{}:file.txt", kept.id)]),
        b"unsaved thought\n"
    );
    execute(root, Operation::Continue).unwrap();
    assert!(catalog(root).unwrap().integration.is_none());
}

#[test]
fn deleting_unmerged_commits_keeps_them() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    git(root, &["switch", "-qc", "a/b"]);
    let lost = write_commit(root, "lost.txt", "work\n", "Work");
    git(root, &["switch", "-q", "main"]);
    failed(execute(root, delete("a/b")));
    let force = Operation::DeleteBranch {
        name: "a/b".into(),
        unmerged: true,
    };
    let review = prepare(root, force.clone()).unwrap();
    git(root, &["branch", "-f", "a/b", "main"]);
    assert_eq!(
        review.execute(&mut Execution::new(Prompts::Never)),
        Err(Error::Stale)
    );
    git(root, &["branch", "-f", "a/b", &lost]);
    execute(root, force).unwrap();
    let kept = recoveries(root).remove(0);
    assert_eq!(
        (&kept.kind, &kept.id),
        (&RecoveryKind::Branch("a/b".into()), &lost)
    );
    execute(root, Operation::Restore(kept)).unwrap();
    assert_eq!(git(root, &["rev-parse", "a/b"]), lost);

    // Commits made without a branch are kept when leaving them.
    execute(
        root,
        Operation::SwitchCommit(git(root, &["rev-parse", "main"])),
    )
    .unwrap();
    let detached = write_commit(root, "loose.txt", "loose\n", "Loose");
    execute(root, Operation::SwitchBranch("main".into())).unwrap();
    assert_eq!(recoveries(root)[0].id, detached);
}

#[test]
fn a_dropped_stash_is_kept_with_its_untracked_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    fs::write(root.join("file.txt"), "changed\n").unwrap();
    fs::write(root.join("new.txt"), "new\n").unwrap();
    execute(
        root,
        Operation::StashSave {
            message: Some("Both".into()),
            untracked: true,
        },
    )
    .unwrap();
    assert!(!root.join("new.txt").exists());
    let saved = catalog(root).unwrap().stashes.remove(0);
    assert!(saved.summary.ends_with("Both"));
    assert_eq!(bd_git::diff_stash(root, &saved.id, 3).unwrap().len(), 2);
    execute(root, Operation::StashDrop(saved)).unwrap();
    assert!(catalog(root).unwrap().stashes.is_empty());
    execute(root, Operation::Restore(recoveries(root).remove(0))).unwrap();
    assert_eq!(
        (read(root, "file.txt"), read(root, "new.txt")),
        ("changed\n".into(), "new\n".into())
    );
}

#[test]
fn a_pull_stops_after_the_fetch_if_files_changed_meanwhile() {
    let temp = tempfile::tempdir().unwrap();
    let (origin, root) = with_remote(temp.path());
    let other = temp.path().join("other");
    git(
        temp.path(),
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    configure(&other);
    write_commit(&other, "file.txt", "remote\n", "Remote");
    git(
        &origin,
        &["fetch", "-q", other.to_str().unwrap(), "main:main"],
    );
    let before = git(&root, &["rev-parse", "HEAD"]);
    let review = prepare(&root, Operation::Pull(PullMode::Merge)).unwrap();
    // Git's own progress output arrives while the fetch is still running.
    let file = root.join("file.txt");
    let mut execution =
        Execution::new(Prompts::Never).with_output(|_| fs::write(&file, "typing\n").unwrap());
    let result = review.execute(&mut execution);
    drop(execution);
    assert!(
        matches!(&result, Err(Error::Command(text)) if text.contains("fetch is complete")),
        "{result:?}"
    );
    assert_eq!(read(&root, "file.txt"), "typing\n");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), before);

    // Each way of pulling, including one that stops on a conflict.
    git(&root, &["restore", "file.txt"]);
    execute(&root, Operation::Pull(PullMode::FastForward)).unwrap();
    assert_eq!(read(&root, "file.txt"), "remote\n");
    write_commit(&other, "remote.txt", "x\n", "More");
    git(
        &origin,
        &["fetch", "-q", other.to_str().unwrap(), "main:main"],
    );
    write_commit(&root, "local.txt", "x\n", "Local");
    failed(execute(&root, Operation::Pull(PullMode::FastForward)));
    execute(&root, Operation::Pull(PullMode::Rebase)).unwrap();
    assert_eq!(catalog(&root).unwrap().divergence, Some((1, 0)));
    write_commit(&other, "file.txt", "again\n", "Again");
    git(
        &origin,
        &["fetch", "-q", other.to_str().unwrap(), "main:main"],
    );
    write_commit(&root, "file.txt", "mine\n", "Mine");
    stopped(execute(&root, Operation::Pull(PullMode::Merge)));
    assert_eq!(
        catalog(&root).unwrap().integration,
        Some(Integration::Merge)
    );
    execute(&root, Operation::Abort).unwrap();
    assert_eq!(read(&root, "file.txt"), "mine\n");
}

#[test]
fn a_stopped_commit_leaves_the_branch_and_index_alone() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let hooks = root.join(".git/slow-hooks");
    fs::create_dir(&hooks).unwrap();
    fs::write(hooks.join("pre-commit"), "#!/bin/sh\nexec sleep 30\n").unwrap();
    fs::set_permissions(
        hooks.join("pre-commit"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    git(root, &["config", "core.hooksPath", hooks.to_str().unwrap()]);
    fs::write(root.join("file.txt"), "new\n").unwrap();
    stage_all(root).unwrap();
    let before = git(root, &["rev-parse", "HEAD"]);
    let review = prepare(root, Operation::Commit("Slow".into())).unwrap();
    let start = std::time::Instant::now();
    let mut execution =
        Execution::new(Prompts::Never).with_cancel(|| start.elapsed().as_millis() > 300);
    assert_eq!(review.execute(&mut execution), Err(Error::Cancelled));
    assert!(start.elapsed().as_secs() < 10);
    assert_eq!(git(root, &["rev-parse", "HEAD"]), before);
    assert_eq!(inspect(root, 0).unwrap().status.staged, 1);
    assert!(!root.join(".git/index.lock").exists());
}
