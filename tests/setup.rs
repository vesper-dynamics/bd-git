//! Making, finding, copying and sharing repositories, and what fails on the way.
mod common;
use bd_git::{
    CloneOptions, Error, Execution, HistoryOptions, PatchSource, Prompts, RemoteUrl, clone,
    discover, export, history, init, inspect, stage_all, untracked_file,
    workflow::{Operation, Risk, catalog, prepare, remote_url},
};
use common::*;
use std::{ffi::OsStr, fs, os::unix::ffi::OsStrExt, path::Path};

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn init_and_discover_from_odd_folders() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let odd = base.join(OsStr::from_bytes(b"odd \xff\nname"));
    fs::create_dir(&odd).unwrap();
    fs::write(odd.join("existing"), "kept\n").unwrap();
    assert_eq!(discover(&odd), Err(Error::Open));
    assert_eq!(init(&odd, "trunk").unwrap(), odd);
    refused(init(&odd, "main"));
    refused(init(&base.join("new"), "bad name"));
    let snapshot = inspect(&odd, 5).unwrap();
    assert_eq!(snapshot.status.branch.as_deref(), Some("trunk"));
    assert_eq!((snapshot.files.len(), snapshot.commits.len()), (1, 0));
    fs::create_dir_all(odd.join("deep/er")).unwrap();
    assert_eq!(discover(&odd.join("deep/er")).unwrap(), odd);
    assert_eq!(discover(&odd.join("existing")).unwrap(), odd);

    // The first branch can change before the first commit.
    let first = Operation::CreateBranch {
        name: "main".into(),
        start: None,
        switch: true,
    };
    execute(&odd, first).unwrap();
    assert_eq!(catalog(&odd).unwrap().branch.as_deref(), Some("main"));

    let bare = base.join("bare");
    fs::create_dir(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare"]);
    assert_eq!(discover(&bare), Err(Error::Root));
    let reftable = base.join("reftable");
    fs::create_dir(&reftable).unwrap();
    git(&reftable, &["init", "-q", "--ref-format=reftable"]);
    assert!(matches!(inspect(&reftable, 1), Err(Error::Unsupported(_))));
}

#[test]
fn clone_succeeds_whole_or_leaves_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let (origin, _) = with_remote(&base);
    let target = base.join("made/copy");
    let options = CloneOptions {
        url: RemoteUrl::new(origin.clone()).unwrap(),
        directory: target.clone(),
        branch: None,
    };
    let mut seen = Vec::new();
    let root = clone(
        &options,
        &mut Execution::new(Prompts::Never).with_output(|b| seen.extend_from_slice(b)),
    )
    .unwrap();
    assert_eq!(root, target);
    assert!(!seen.is_empty());
    assert_eq!(
        catalog(&root).unwrap().upstream.unwrap().label(),
        "origin/main"
    );
    assert_eq!(names(&base.join("made")), ["copy"]);

    // An occupied folder is never touched.
    fs::write(target.join("mine"), "kept").unwrap();
    refused(clone(&options, &mut Execution::new(Prompts::Never)));
    assert_eq!(fs::read(target.join("mine")).unwrap(), b"kept");

    // Neither a failure nor a stop leaves a partial copy.
    let missing = CloneOptions {
        url: RemoteUrl::new(base.join("nowhere")).unwrap(),
        directory: base.join("made/other"),
        branch: None,
    };
    failed(clone(&missing, &mut Execution::new(Prompts::Never)));
    let stopped = CloneOptions {
        directory: base.join("made/other"),
        ..options
    };
    let asked = std::cell::Cell::new(0);
    let mut execution = Execution::new(Prompts::Never).with_cancel(|| {
        asked.set(asked.get() + 1);
        asked.get() > 1
    });
    assert_eq!(clone(&stopped, &mut execution), Err(Error::Cancelled));
    assert_eq!(names(&base.join("made")), ["copy"]);
}

#[test]
fn a_taken_clone_folder_is_not_replaced_even_if_it_appears_late() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let (origin, _) = with_remote(&base);
    let target = base.join("late");
    let options = CloneOptions {
        url: RemoteUrl::new(origin).unwrap(),
        directory: target.clone(),
        branch: None,
    };
    let mut execution = Execution::new(Prompts::Never).with_output(|_| {
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("mine"), "kept").unwrap();
    });
    refused(clone(&options, &mut execution));
    drop(execution);
    assert_eq!(names(&target), ["mine"]);
    assert_eq!(names(&base), ["late", "origin.git", "work"]);
}

#[test]
fn linked_worktrees() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("main");
    fs::create_dir(&root).unwrap();
    setup(&root);
    let linked = base.join(OsStr::from_bytes(b"linked \xff"));
    let add = |path: &Path, branch: &str| Operation::WorktreeAdd {
        path: path.to_owned(),
        branch: branch.into(),
        create: true,
    };
    refused(execute(&root, add(&root.join("inside"), "x")));
    execute(&root, add(&linked, "side")).unwrap();
    let found = catalog(&root).unwrap().worktrees;
    assert_eq!(found.len(), 2);
    assert!(found[0].main && found[0].current);
    assert_eq!(
        (&found[1].path, found[1].branch.as_deref()),
        (&linked, Some("side"))
    );

    // Everything works inside it, and the branch is known to be in use.
    fs::write(linked.join("file.txt"), "side\n").unwrap();
    stage_all(&linked).unwrap();
    execute(&linked, Operation::Commit("Side".into())).unwrap();
    assert!(catalog(&linked).unwrap().worktrees[1].current);
    failed(execute(&root, Operation::SwitchBranch("side".into())));
    failed(execute(
        &root,
        Operation::DeleteBranch {
            name: "side".into(),
            unmerged: true,
        },
    ));

    // Removal refuses work and announces ignored files.
    fs::write(linked.join("new"), "work\n").unwrap();
    refused(execute(&root, Operation::WorktreeRemove(linked.clone())));
    fs::remove_file(linked.join("new")).unwrap();
    execute(&root, Operation::WorktreeLock(linked.clone())).unwrap();
    refused(execute(&root, Operation::WorktreeRemove(linked.clone())));
    execute(&root, Operation::WorktreeUnlock(linked.clone())).unwrap();
    fs::write(root.join(".git/info/exclude"), "cache\n").unwrap();
    fs::write(linked.join("cache"), "x").unwrap();
    let review = prepare(&root, Operation::WorktreeRemove(linked.clone())).unwrap();
    assert!(review.details().contains("cache") && review.risk() == Risk::Permanent);
    fs::write(linked.join("file.txt"), "late edit\n").unwrap();
    assert_eq!(
        review.execute(&mut Execution::new(Prompts::Never)),
        Err(Error::Stale)
    );
    git(&linked, &["restore", "file.txt"]);
    execute(&root, Operation::WorktreeRemove(linked.clone())).unwrap();
    assert!(!linked.exists());
    assert!(
        inspect(&root, 0)
            .unwrap()
            .branches
            .iter()
            .any(|b| b.name == "side")
    );

    let gone = base.join("gone");
    execute(&root, add(&gone, "gone")).unwrap();
    refused(execute(&root, Operation::WorktreePrune));
    fs::remove_dir_all(&gone).unwrap();
    execute(&root, Operation::WorktreePrune).unwrap();
    assert_eq!(catalog(&root).unwrap().worktrees.len(), 1);
}

#[test]
fn remotes_tags_and_force_push() {
    let temp = tempfile::tempdir().unwrap();
    let (origin, root) = with_remote(temp.path());
    let secret = RemoteUrl::new("https://me:hunter2@example.invalid/x.git").unwrap();
    let add = Operation::RemoteAdd {
        name: "two".into(),
        url: secret.clone(),
    };
    let review = prepare(&root, add.clone()).unwrap();
    assert!(!format!("{review:?}{}", review.details()).contains("hunter2"));
    execute(&root, add.clone()).unwrap();
    refused(execute(&root, add));
    assert_eq!(remote_url(&root, "two").unwrap(), secret);
    execute(
        &root,
        Operation::RemoteRename {
            from: "two".into(),
            to: "spare".into(),
        },
    )
    .unwrap();
    let url = RemoteUrl::new(temp.path().join("nowhere")).unwrap();
    execute(
        &root,
        Operation::RemoteSetUrl {
            name: "spare".into(),
            url,
        },
    )
    .unwrap();
    failed(execute(&root, fetch("spare")));
    execute(&root, Operation::RemoteRemove("spare".into())).unwrap();
    assert_eq!(catalog(&root).unwrap().remotes, ["origin"]);

    let head = git(&root, &["rev-parse", "HEAD"]);
    let tag = Operation::TagCreate {
        name: "v1".into(),
        commit: head,
        message: Some("First\n\n# not a comment".into()),
    };
    execute(&root, tag).unwrap();
    assert_eq!(git(&root, &["cat-file", "-t", "v1"]), "tag");
    assert!(git(&root, &["tag", "-l", "--format=%(contents)", "v1"]).contains("# not a comment"));
    let (remote, name) = ("origin".to_owned(), "v1".to_owned());
    execute(
        &root,
        Operation::TagPush {
            remote: remote.clone(),
            name: name.clone(),
        },
    )
    .unwrap();
    assert_eq!(git(&origin, &["tag"]), "v1");
    execute(&root, Operation::TagDeleteRemote { remote, name }).unwrap();
    assert_eq!(git(&origin, &["tag"]), "");
    execute(&root, Operation::TagDelete("v1".into())).unwrap();

    // Replacing history states what is lost and refuses a moved remote.
    write_commit(&root, "file.txt", "two\n", "Two");
    execute(&root, Operation::Push("origin".into())).unwrap();
    execute(&root, Operation::Amend(Some("Reworded\n\nBody".into()))).unwrap();
    assert_eq!(
        inspect(&root, 1).unwrap().commits[0].message,
        "Reworded\n\nBody"
    );
    failed(execute(&root, Operation::Push("origin".into())));
    let review = prepare(&root, Operation::ForcePushWithLease).unwrap();
    assert_eq!(review.risk(), Risk::Permanent);
    assert!(
        review.details().contains("removes 1 commit "),
        "{}",
        review.details()
    );
    git(&origin, &["branch", "-f", "main", "main~1"]);
    failed(review.execute(&mut Execution::new(Prompts::Never)));
    execute(&root, fetch("origin")).unwrap();
    execute(&root, Operation::ForcePushWithLease).unwrap();

    // Undo keeps the changes staged.
    execute(&root, Operation::UndoCommit).unwrap();
    assert_eq!(inspect(&root, 1).unwrap().status.staged, 1);
    refused(execute(&root, Operation::UndoCommit));
}

#[test]
fn branches_and_upstreams() {
    let temp = tempfile::tempdir().unwrap();
    let (_, root) = with_remote(temp.path());
    write_commit(&root, "file.txt", "two\n", "Two");
    let create = |name: &str, start: Option<&str>, switch| Operation::CreateBranch {
        name: name.into(),
        start: start.map(Into::into),
        switch,
    };
    execute(&root, create("old", Some("HEAD~1"), false)).unwrap();
    refused(execute(&root, create("old", None, false)));
    refused(execute(&root, create("x", Some("--all"), false)));
    fs::write(root.join("file.txt"), "edited\n").unwrap();
    execute(&root, create("carry", None, true)).unwrap();
    assert_eq!(fs::read(root.join("file.txt")).unwrap(), b"edited\n");
    failed(execute(&root, Operation::SwitchBranch("old".into())));
    assert_eq!(fs::read(root.join("file.txt")).unwrap(), b"edited\n");
    git(&root, &["restore", "file.txt"]);
    execute(
        &root,
        Operation::RenameBranch {
            from: "old".into(),
            to: "older".into(),
        },
    )
    .unwrap();
    let follow = |upstream: Option<&str>| Operation::SetUpstream {
        branch: "older".into(),
        upstream: upstream.map(Into::into),
    };
    refused(execute(&root, follow(Some("origin/none"))));
    execute(&root, follow(Some("origin/main"))).unwrap();
    let upstream = || {
        let branches = inspect(&root, 0).unwrap().branches;
        branches
            .into_iter()
            .find(|b| b.name == "older")
            .unwrap()
            .upstream
    };
    assert_eq!(upstream().as_deref(), Some("origin/main"));
    execute(&root, follow(None)).unwrap();
    assert_eq!(upstream(), None);
}

#[test]
fn history_pages_follows_files_and_other_references() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    for number in 0..6 {
        write_commit(
            root,
            "log.txt",
            &format!("{}line {number}\n", "same\n".repeat(20)),
            &format!("Log {number}"),
        );
        write_commit(
            root,
            "other.txt",
            &number.to_string(),
            &format!("Other {number}\n\nBody"),
        );
    }
    git(root, &["mv", "log.txt", "renamed.txt"]);
    git(root, &["commit", "-qm", "Rename"]);
    let read = |options: HistoryOptions| -> Vec<String> {
        history(root, &options)
            .unwrap()
            .into_iter()
            .map(|c| c.summary)
            .collect()
    };
    let all = read(HistoryOptions::new(100));
    assert_eq!(all.len(), 14);
    let page = HistoryOptions {
        skip: 3,
        ..HistoryOptions::new(4)
    };
    assert_eq!(read(page), all[3..7]);
    let file = |skip, limit| HistoryOptions {
        path: Some(path("renamed.txt")),
        skip,
        ..HistoryOptions::new(limit)
    };
    let followed = read(file(0, 100));
    assert_eq!((followed.len(), followed[0].as_str()), (7, "Rename"));
    assert_eq!(read(file(2, 3)), followed[2..5]);
    let older = HistoryOptions {
        reference: Some("HEAD~13".into()),
        ..HistoryOptions::new(9)
    };
    assert_eq!(read(older), ["Base"]);
    let unknown = HistoryOptions {
        reference: Some("--all".into()),
        ..HistoryOptions::new(9)
    };
    assert_eq!(history(root, &unknown), Err(Error::Invalid));
}

#[test]
fn patches_move_every_kind_of_change() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    fs::write(root.join("data"), b"a\0b").unwrap();
    stage_all(root).unwrap();
    execute(root, Operation::Commit("Seed".into())).unwrap();
    refused(export(root, &PatchSource::Worktree));
    fs::write(root.join("data"), b"a\0c").unwrap();
    fs::write(root.join("file.txt"), "patched\n").unwrap();
    let patch = export(root, &PatchSource::Worktree).unwrap();
    failed(prepare(
        root,
        Operation::ApplyPatch {
            patch: patch.clone(),
            stage: false,
        },
    ));
    git(root, &["restore", "."]);
    let apply = Operation::ApplyPatch {
        patch: patch.clone(),
        stage: true,
    };
    let review = prepare(root, apply).unwrap();
    assert!(review.details().contains("- data") && review.details().contains("- file.txt"));
    review.execute(&mut Execution::new(Prompts::Never)).unwrap();
    assert_eq!(fs::read(root.join("data")).unwrap(), b"a\0c");
    assert_eq!(inspect(root, 0).unwrap().status.staged, 2);
    assert_eq!(export(root, &PatchSource::Staged).unwrap(), patch);
    execute(root, Operation::Commit("Patched".into())).unwrap();
    let head = git(root, &["rev-parse", "HEAD"]);
    let mail = export(root, &PatchSource::Commit(head)).unwrap();
    assert!(String::from_utf8_lossy(&mail).contains("Subject: [PATCH] Patched"));
    // Nothing outside the worktree can be written.
    let escape = b"--- /dev/null\n+++ b/../escaped\n@@ -0,0 +1 @@\n+x\n".to_vec();
    failed(prepare(
        root,
        Operation::ApplyPatch {
            patch: escape,
            stage: false,
        },
    ));
}

#[test]
fn only_untracked_files_can_be_trashed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    setup(&root);
    fs::write(root.join("new"), "x").unwrap();
    assert_eq!(
        untracked_file(&root, &path("new")).unwrap(),
        root.join("new")
    );
    git(&root, &["add", "new"]);
    assert_eq!(untracked_file(&root, &path("new")), Err(Error::Stale));
    assert_eq!(untracked_file(&root, &path("file.txt")), Err(Error::Stale));
    assert!(bd_git::RepoPath::new("../x").is_err());
}
