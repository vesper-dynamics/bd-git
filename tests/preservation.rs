//! Data preservation across review, recovery and concurrent Git writes.
mod common;
use bd_git::{
    Error, Execution, Prompts, stage, stage_all,
    workflow::{Operation, catalog, prepare},
};
use common::*;
use std::{cell::Cell, fs, os::unix::fs::PermissionsExt};

#[test]
fn leading_lf_is_part_of_the_ignored_path() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    setup(r);
    write_commit(r, ".gitignore", "*mine\n", "ignore");
    git(r, &["switch", "-qc", "topic"]);
    fs::write(r.join("\nmine"), "incoming").unwrap();
    git(r, &["add", "-f", "--", "\nmine"]);
    git(r, &["commit", "-qm", "new"]);
    git(r, &["switch", "-q", "main"]);
    fs::write(r.join("mine"), "sibling").unwrap();
    execute(r, Operation::SwitchBranch("topic".into())).unwrap();
    assert_eq!(fs::read(r.join("mine")).unwrap(), b"sibling");
    git(r, &["switch", "-q", "main"]);
    fs::write(r.join("\nmine"), "personal").unwrap();
    refused(execute(r, Operation::SwitchBranch("topic".into())));
    assert_eq!(fs::read(r.join("\nmine")).unwrap(), b"personal");
}

#[test]
fn stale_binary_and_text_discards_are_refused() {
    for (a, b) in [
        (b"a\0old".as_slice(), b"b\0new".as_slice()),
        (b"old".as_slice(), b"new".as_slice()),
    ] {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        setup(r);
        let f = r.join("file.txt");
        fs::write(&f, a).unwrap();
        let rev = prepare(r, Operation::Discard(path("file.txt"))).unwrap();
        fs::write(&f, b).unwrap();
        assert_eq!(
            rev.execute(&mut Execution::new(Prompts::Never)),
            Err(Error::Stale)
        );
        assert_eq!(fs::read(f).unwrap(), b);
    }
}

#[test]
fn a_writer_at_the_execution_boundary_cannot_replace_reviewed_inputs() {
    for commit in [false, true] {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        setup(r);
        let f = r.join("file.txt");
        fs::write(&f, "reviewed").unwrap();
        let op = if commit {
            stage_all(r).unwrap();
            Operation::Commit("ok".into())
        } else {
            Operation::Discard(path("file.txt"))
        };
        let rev = prepare(r, op).unwrap();
        let n = Cell::new(0);
        let result = rev.execute(&mut Execution::new(Prompts::Never).with_cancel(|| {
            n.set(n.get() + 1);
            if n.get() == 2 {
                fs::write(&f, "late").unwrap();
                if commit {
                    git(r, &["add", "file.txt"]);
                }
            }
            false
        }));
        let kept = catalog(r)
            .unwrap()
            .recoveries
            .iter()
            .map(|k| git(r, &["show", &format!("{}:file.txt", k.id)]))
            .collect::<Vec<_>>();
        assert_eq!(result, Err(Error::Stale));
        assert_eq!(fs::read(f).unwrap(), b"late");
        assert_eq!(git(r, &["show", "HEAD:file.txt"]), "base");
        if commit {
            assert_eq!(git(r, &["show", ":file.txt"]), "late");
        } else {
            assert_eq!(kept, ["reviewed"]);
        }
    }
}

#[test]
fn restaging_retains_the_index_version() {
    for action in ["all", "file", "hunk"] {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        setup(r);
        let f = r.join("file.txt");
        fs::write(&f, "index only").unwrap();
        stage_all(r).unwrap();
        fs::write(&f, "disk").unwrap();
        let name = path("file.txt");
        match action {
            "all" => stage_all(r).unwrap(),
            "file" => stage(r, &name).unwrap(),
            _ => {
                let diff = bd_git::diff_file(r, &name, bd_git::Comparison::Worktree, 3).unwrap();
                bd_git::stage_hunk(r, &diff, 0).unwrap();
            }
        }
        assert_eq!(git(r, &["show", ":file.txt"]), "disk");
        let kept = catalog(r).unwrap().recoveries.remove(0);
        assert_eq!(
            git(r, &["show", &format!("{}:file.txt", kept.id)]),
            "index only"
        );
    }
}

#[test]
fn cancelling_git_stops_a_hook_that_ignores_term() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    setup(r);
    let dir = r.join(".git/slow");
    fs::create_dir(&dir).unwrap();
    git(r, &["config", "core.hooksPath", dir.to_str().unwrap()]);
    let h = dir.join("pre-commit");
    fs::write(
        &h,
        "#!/bin/sh\ntrap '' TERM\necho $$ >.git/pid\nexec sleep 20\n",
    )
    .unwrap();
    fs::set_permissions(&h, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(r.join("file.txt"), "new").unwrap();
    stage_all(r).unwrap();
    let p = r.join(".git/pid");
    let result = prepare(r, Operation::Commit("x".into()))
        .unwrap()
        .execute(&mut Execution::new(Prompts::Never).with_cancel(|| p.exists()));
    let pid = fs::read_to_string(p).unwrap();
    assert_eq!(result, Err(Error::Cancelled));
    assert!(!r.join(".git/index.lock").exists());
    for _ in 0..100 {
        let status = fs::read_to_string(format!("/proc/{}/status", pid.trim())).unwrap_or_default();
        if status.is_empty() || status.contains("State:\tZ") {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the cancelled hook is still running");
}

#[test]
fn patches_cannot_delete_untracked_or_ignored_files() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    setup(r);
    let f = r.join("loose");
    fs::write(&f, "private\n").unwrap();
    let patch = b"diff --git a/loose b/loose\ndeleted file mode 100644\n--- a/loose\n+++ /dev/null\n@@ -1 +0,0 @@\n-private\n".to_vec();
    for ignored in [false, true] {
        if ignored {
            fs::write(r.join(".git/info/exclude"), "loose\n").unwrap();
        }
        for stage in [false, true] {
            assert!(
                prepare(
                    r,
                    Operation::ApplyPatch {
                        patch: patch.clone(),
                        stage
                    }
                )
                .is_err()
            );
            assert_eq!(fs::read(&f).unwrap(), b"private\n");
        }
    }
}

#[test]
fn conflict_marker_width_follows_attributes() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    setup(r);
    write_commit(
        r,
        ".gitattributes",
        "file.txt conflict-marker-size=10\n",
        "attr",
    );
    git(r, &["switch", "-qc", "other"]);
    write_commit(r, "file.txt", "other\n", "other");
    git(r, &["switch", "-q", "main"]);
    write_commit(r, "file.txt", "main\n", "main");
    stopped(execute(r, Operation::Merge("other".into())));
    assert!(
        bd_git::conflict(r, &path("file.txt"))
            .unwrap()
            .has_markers()
    );
    refused(stage_all(r));
    refused(stage(r, &path("file.txt")));
    assert!(!git(r, &["ls-files", "-u"]).is_empty());
    execute(
        r,
        Operation::MarkResolved {
            path: path("file.txt"),
            with_markers: true,
        },
    )
    .unwrap();
    assert!(git(r, &["ls-files", "-u"]).is_empty());
}

#[test]
fn moved_branch_survives_forced_deletion() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    setup(r);
    git(r, &["branch", "other"]);
    let new = git(
        r,
        &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "late"],
    );
    let rev = prepare(
        r,
        Operation::DeleteBranch {
            name: "other".into(),
            unmerged: true,
        },
    )
    .unwrap();
    let n = Cell::new(0);
    let result = rev.execute(&mut Execution::new(Prompts::Never).with_cancel(|| {
        n.set(n.get() + 1);
        if n.get() == 2 {
            git(r, &["update-ref", "refs/heads/other", &new]);
        }
        false
    }));
    assert_eq!(result, Err(Error::Stale));
    assert_eq!(git(r, &["rev-parse", "other"]), new);
    assert_eq!(
        catalog(r).unwrap().recoveries[0].id,
        git(r, &["rev-parse", "HEAD"])
    );
}

#[test]
fn ignored_worktree_subtrees_are_checked_by_content() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path().join("main");
    fs::create_dir(&r).unwrap();
    let r = r.as_path();
    setup(r);
    write_commit(r, ".gitignore", "ignored/\n", "ignore");
    git(r, &["worktree", "add", "-q", "../other", "-b", "other"]);
    let p = t.path().join("other");
    fs::create_dir(p.join("ignored")).unwrap();
    fs::write(p.join("ignored/a"), "a").unwrap();
    let rev = prepare(r, Operation::WorktreeRemove(p.clone())).unwrap();
    fs::write(p.join("ignored/b"), "brand new").unwrap();
    assert_eq!(
        rev.execute(&mut Execution::new(Prompts::Never)),
        Err(Error::Stale)
    );
    assert_eq!(fs::read(p.join("ignored/b")).unwrap(), b"brand new");
    fs::remove_file(p.join("ignored/b")).unwrap();
    fs::write(p.join("ignored/a"), "b").unwrap();
    assert_eq!(
        rev.execute(&mut Execution::new(Prompts::Never)),
        Err(Error::Stale)
    );
}

#[test]
fn stash_checks_untracked_bytes() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    setup(r);
    fs::write(r.join("new"), "a").unwrap();
    let rev = prepare(
        r,
        Operation::StashSave {
            untracked: true,
            message: None,
        },
    )
    .unwrap();
    fs::write(r.join("new"), "b").unwrap();
    assert_eq!(
        rev.execute(&mut Execution::new(Prompts::Never)),
        Err(Error::Stale)
    );
    assert_eq!(fs::read(r.join("new")).unwrap(), b"b");
}

#[test]
fn refuse_lossy_disk_recovery() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    setup(r);
    write_commit(r, ".gitattributes", "file.txt text eol=lf\n", "attr");
    let f = r.join("file.txt");
    fs::write(&f, "mine\r\n").unwrap();
    refused(execute(r, Operation::Discard(path("file.txt"))));
    assert_eq!(fs::read(f).unwrap(), b"mine\r\n");
}

#[test]
fn pull_cannot_change_destination_during_fetch() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path().join("client");
    fs::create_dir(&r).unwrap();
    let r = r.as_path();
    setup(r);
    let remote = t.path().join("origin");
    git(r, &["clone", "-q", ".", remote.to_str().unwrap()]);
    configure(&remote);
    git(r, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(r, &["fetch", "origin"]);
    git(r, &["branch", "-u", "origin/main"]);
    write_commit(&remote, "file.txt", "expected", "expected");
    git(&remote, &["switch", "-qc", "other"]);
    write_commit(&remote, "file.txt", "unexpected", "unexpected");
    let rev = prepare(r, Operation::Pull(bd_git::workflow::PullMode::FastForward)).unwrap();
    let changed = Cell::new(false);
    let result = rev.execute(&mut Execution::new(Prompts::Never).with_output(|_| {
        if !changed.replace(true) {
            git(r, &["config", "branch.main.merge", "refs/heads/other"]);
        }
    }));
    assert!(changed.get());
    assert!(matches!(result, Err(Error::Command(text)) if text.contains("upstream changed")));
    assert_eq!(git(r, &["show", "HEAD:file.txt"]), "base");
}

#[test]
fn patch_review_cannot_materialize_a_missing_file() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    setup(r);
    let f = r.join("file.txt");
    fs::write(&f, "patched\n").unwrap();
    let patch = output(r, &["diff"]);
    fs::write(&f, "base\n").unwrap();
    let idx = r.join(".git/index");
    let before = fs::read(&idx).unwrap();
    let op = Operation::ApplyPatch { patch, stage: true };
    assert_eq!(
        prepare(r, op.clone()).unwrap().risk(),
        bd_git::workflow::Risk::Removes
    );
    assert_eq!(fs::read(&idx).unwrap(), before);
    fs::remove_file(&f).unwrap();
    assert!(prepare(r, op).is_err());
    assert!(!f.exists());
    assert_eq!(fs::read(idx).unwrap(), before);
}

#[test]
fn abort_checks_files_from_later_rebase_commits() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    setup(r);
    git(r, &["switch", "-qc", "up"]);
    write_commit(r, "file.txt", "up\n", "up");
    git(r, &["switch", "-q", "main"]);
    write_commit(r, "file.txt", "mine\n", "mine");
    write_commit(r, "later", "committed\n", "later");
    stopped(execute(r, Operation::Rebase("up".into())));
    let f = r.join("later");
    fs::write(r.join(".git/info/exclude"), "later\n").unwrap();
    fs::write(&f, "untracked").unwrap();
    refused(execute(r, Operation::Abort));
    assert_eq!(fs::read(&f).unwrap(), b"untracked");
    fs::remove_file(&f).unwrap();
    execute(r, Operation::Abort).unwrap();
    assert_eq!(fs::read(f).unwrap(), b"committed\n");
}

#[test]
fn stash_drop_cannot_follow_a_moved_selector() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    setup(r);
    let f = r.join("file.txt");
    fs::write(&f, "old").unwrap();
    execute(r, stash()).unwrap();
    let old = catalog(r).unwrap().stashes.remove(0);
    let rev = prepare(r, Operation::StashDrop(old)).unwrap();
    let n = Cell::new(0);
    let result = rev.execute(&mut Execution::new(Prompts::Never).with_cancel(|| {
        n.set(n.get() + 1);
        if n.get() == 2 {
            fs::write(&f, "new").unwrap();
            git(r, &["stash", "save", "new"]);
        }
        false
    }));
    assert_eq!(result, Err(Error::Stale));
    assert_eq!(git(r, &["show", "stash:file.txt"]), "new");
    assert_eq!(git(r, &["show", "stash@{1}:file.txt"]), "old");
}

#[test]
fn an_add_during_the_hook_survives_without_entering_the_commit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let file = root.join("file.txt");
    fs::write(&file, "approved").unwrap();
    stage_all(root).unwrap();
    let hooks = root.join(".git/hooks-test");
    fs::create_dir(&hooks).unwrap();
    git(root, &["config", "core.hooksPath", hooks.to_str().unwrap()]);
    let hook = hooks.join("pre-commit");
    // Simulate an independent Git process AFTER git commit has started.
    fs::write(
        &hook,
        "#!/bin/sh\nunset GIT_INDEX_FILE\nprintf outside >file.txt\ngit add file.txt\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let result = execute(root, Operation::Commit("reviewed".into()));
    assert!(matches!(result, Err(Error::Command(message)) if message.contains("Git committed")));
    assert_eq!(git(root, &["show", "HEAD:file.txt"]), "approved");
    assert_eq!(git(root, &["show", ":file.txt"]), "outside");
    assert_eq!(fs::read(file).unwrap(), b"outside");
}

#[test]
fn staged_snapshot_checks_branch_even_at_the_same_commit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    fs::write(root.join("file.txt"), "work").unwrap();
    stage_all(root).unwrap();
    let base = bd_git::inspect(root, 0).unwrap().commit_base;
    git(root, &["switch", "-qc", "other"]);
    for op in [Operation::Commit("draft".into()), Operation::Amend(None)] {
        assert_eq!(base.prepare(root, op), Err(Error::Stale));
    }
}

#[test]
fn patch_review_preserves_both_local_versions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let file = root.join("file.txt");
    fs::write(&file, "index\n").unwrap();
    stage_all(root).unwrap();
    fs::write(&file, "disk\n").unwrap();
    // A rename can apply to both versions without matching a text hunk.
    let patch = b"diff --git a/file.txt b/renamed\nsimilarity index 100%\nrename from file.txt\nrename to renamed\n".to_vec();
    let review = prepare(
        root,
        Operation::ApplyPatch {
            patch,
            stage: false,
        },
    )
    .unwrap();
    assert_eq!(review.risk(), bd_git::workflow::Risk::Removes);
    review.execute(&mut Execution::new(Prompts::Never)).unwrap();
    let kept = catalog(root).unwrap().recoveries.remove(0);
    assert_eq!(
        git(root, &["show", &format!("{}:file.txt", kept.id)]),
        "disk"
    );
    assert_eq!(
        git(root, &["show", &format!("{}^2:file.txt", kept.id)]),
        "index"
    );
    assert_eq!(fs::read(root.join("renamed")).unwrap(), b"disk\n");
}

#[test]
fn a_forced_deletion_still_respects_other_worktrees() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("main");
    fs::create_dir(&root).unwrap();
    setup(&root);
    git(&root, &["worktree", "add", "-q", "../other", "-b", "other"]);
    let operation = Operation::DeleteBranch {
        name: "other".into(),
        unmerged: true,
    };
    assert!(execute(&root, operation).is_err());
    assert_eq!(
        git(&root, &["rev-parse", "other"]),
        git(&root, &["rev-parse", "HEAD"])
    );
}

#[test]
fn changing_only_a_link_target_invalidates_stash_review() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let link = root.join("link");
    std::os::unix::fs::symlink("first", &link).unwrap();
    let review = prepare(
        root,
        Operation::StashSave {
            untracked: true,
            message: None,
        },
    )
    .unwrap();
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("other", &link).unwrap();
    assert_eq!(
        review.execute(&mut Execution::new(Prompts::Never)),
        Err(Error::Stale)
    );
    assert_eq!(fs::read_link(link).unwrap(), std::path::Path::new("other"));
}
