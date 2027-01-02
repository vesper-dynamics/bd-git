//! Real disposable Git integration fixtures. No network, host repository or credentials.
use bd_git::{
    Comparison, Error,
    workflow::{self, ConflictSide, Integration, Operation},
};
use std::{fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().into()
}
fn setup(root: &Path) {
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.name", "Fixture"]);
    git(root, &["config", "user.email", "fixture@example.invalid"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    git(root, &["config", "core.hooksPath", "/dev/null"]);
    fs::write(root.join("file.txt"), "base\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Base"]);
}
fn execute(root: &Path, op: Operation) -> Result<(), Error> {
    workflow::prepare(root, op)?.execute()
}
fn write_commit(root: &Path, file: &str, content: &str, msg: &str) -> String {
    fs::write(root.join(file), content).unwrap();
    git(root, &["add", "--", file]);
    git(root, &["commit", "-qm", msg]);
    git(root, &["rev-parse", "HEAD"])
}
#[test]
fn remote_push_fetch_pull_and_refuse_divergence() {
    let temp = tempfile::tempdir().unwrap();
    let origin = temp.path().join("origin.git");
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    fs::create_dir(&origin).unwrap();
    fs::create_dir(&first).unwrap();
    git(&origin, &["init", "--bare", "-q", "-b", "main"]);
    setup(&first);
    git(
        &first,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    execute(&first, Operation::Push("origin".into())).unwrap();
    let c = workflow::catalog(&first).unwrap();
    assert_eq!(c.upstream.unwrap().reference, "refs/heads/main");
    git(
        temp.path(),
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            second.to_str().unwrap(),
        ],
    );
    git(&second, &["config", "user.name", "Fixture"]);
    git(
        &second,
        &["config", "user.email", "fixture@example.invalid"],
    );
    git(&second, &["config", "commit.gpgsign", "false"]);
    git(&second, &["config", "core.hooksPath", "/dev/null"]);
    let incoming = write_commit(&second, "other.txt", "remote\n", "Second");
    execute(&second, Operation::Push("origin".into())).unwrap();
    execute(&first, Operation::Fetch("origin".into())).unwrap();
    assert_eq!(workflow::catalog(&first).unwrap().divergence, Some((0, 1)));
    execute(&first, Operation::Pull).unwrap();
    assert_eq!(git(&first, &["rev-parse", "HEAD"]), incoming);
    let first_tip = write_commit(&first, "local.txt", "local\n", "Local");
    write_commit(&second, "else.txt", "other\n", "Other");
    execute(&second, Operation::Push("origin".into())).unwrap();
    assert_eq!(execute(&first, Operation::Pull), Err(Error::Command));
    assert_eq!(git(&first, &["rev-parse", "HEAD"]), first_tip);
    assert_eq!(
        execute(&first, Operation::Push("origin".into())),
        Err(Error::Command)
    );
    execute(&first, Operation::MergeUpstream).unwrap();
    assert!(first.join("else.txt").exists());
    execute(&first, Operation::Push("origin".into())).unwrap();
    git(&second, &["switch", "-q", "-c", "feature-extra"]);
    write_commit(&second, "feature.txt", "feature\n", "Feature");
    execute(&second, Operation::Push("origin".into())).unwrap();
    execute(&first, Operation::Fetch("origin".into())).unwrap();
    assert!(
        workflow::catalog(&first)
            .unwrap()
            .remote_branches
            .contains(&"origin/feature-extra".into())
    );
    execute(
        &first,
        Operation::TrackRemote("origin/feature-extra".into()),
    )
    .unwrap();
    assert_eq!(
        workflow::catalog(&first).unwrap().branch.as_deref(),
        Some("feature-extra")
    );
    assert!(first.join("feature.txt").exists());
    fs::write(first.join("feature.txt"), "amended\n").unwrap();
    git(&first, &["add", "feature.txt"]);
    let old = git(&first, &["rev-parse", "HEAD"]);
    execute(&first, Operation::Amend).unwrap();
    assert_ne!(git(&first, &["rev-parse", "HEAD"]), old);
    assert_eq!(git(&first, &["log", "-1", "--format=%s"]), "Feature");
    assert_eq!(
        execute(&first, Operation::Push("origin".into())),
        Err(Error::Command)
    );
    let lease = workflow::prepare(&first, Operation::ForcePushWithLease).unwrap();
    write_commit(&second, "remote-change.txt", "new remote\n", "Remote moved");
    execute(&second, Operation::Push("origin".into())).unwrap();
    assert_eq!(lease.execute(), Err(Error::Command));
    // Fetch and review the new exact lease before deliberately rewriting.
    execute(&first, Operation::Fetch("origin".into())).unwrap();
    execute(&first, Operation::ForcePushWithLease).unwrap();
    assert_eq!(
        git(&origin, &["rev-parse", "refs/heads/feature-extra"]),
        git(&first, &["rev-parse", "HEAD"])
    );
    // Changed remote configuration invalidates the review even if the name is the same.
    let review = workflow::prepare(&first, Operation::Fetch("origin".into())).unwrap();
    git(
        &first,
        &["remote", "set-url", "origin", second.to_str().unwrap()],
    );
    assert_eq!(review.execute(), Err(Error::Stale));
}

#[test]
fn stash_round_trip_guard_and_tags() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    fs::write(root.join("file.txt"), "new\n").unwrap();
    let review = workflow::prepare(root, Operation::StashSave).unwrap();
    fs::write(root.join("file.txt"), "newer\n").unwrap();
    assert_eq!(review.execute(), Err(Error::Stale));
    assert_eq!(
        fs::read_to_string(root.join("file.txt")).unwrap(),
        "newer\n"
    );
    execute(root, Operation::StashSave).unwrap();
    let stash = workflow::catalog(root).unwrap().stashes.remove(0);
    assert_eq!(fs::read_to_string(root.join("file.txt")).unwrap(), "base\n");
    execute(root, Operation::StashApply(stash.clone())).unwrap();
    assert_eq!(
        fs::read_to_string(root.join("file.txt")).unwrap(),
        "newer\n"
    );
    assert_eq!(workflow::catalog(root).unwrap().stashes.len(), 1);
    git(root, &["restore", "file.txt"]);
    execute(root, Operation::StashPop(stash)).unwrap();
    assert_eq!(
        fs::read_to_string(root.join("file.txt")).unwrap(),
        "newer\n"
    );
    assert!(workflow::catalog(root).unwrap().stashes.is_empty());
    execute(root, Operation::StashSave).unwrap();
    let stash = workflow::catalog(root).unwrap().stashes.remove(0);
    let review = workflow::prepare(root, Operation::StashDrop(stash)).unwrap();
    fs::write(root.join("file.txt"), "next\n").unwrap();
    execute(root, Operation::StashSave).unwrap();
    assert_eq!(review.execute(), Err(Error::Stale));
    let stash = workflow::catalog(root).unwrap().stashes.remove(0);
    execute(root, Operation::StashDrop(stash)).unwrap();
    let head = git(root, &["rev-parse", "HEAD"]);
    execute(
        root,
        Operation::TagCreate {
            name: "v0.1".into(),
            commit: head,
        },
    )
    .unwrap();
    assert_eq!(workflow::catalog(root).unwrap().tags, ["v0.1"]);
    execute(root, Operation::TagDelete("v0.1".into())).unwrap();
    assert!(workflow::catalog(root).unwrap().tags.is_empty());
    fs::write(root.join("untracked.tmp"), "keep\n").unwrap();
    assert_eq!(
        workflow::prepare(root, Operation::StashSave),
        Err(Error::Invalid)
    );
}
#[test]
fn conflict_resolution_continue_abort_rebase_and_commit_actions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let base = git(root, &["rev-parse", "HEAD"]);
    git(root, &["switch", "-q", "-c", "topic"]);
    let topic = write_commit(root, "file.txt", "topic\n", "Topic");
    git(root, &["switch", "-q", "main"]);
    let main = write_commit(root, "file.txt", "main\n", "Main");
    assert_eq!(
        execute(root, Operation::Merge("topic".into())),
        Err(Error::Command)
    );
    let c = workflow::catalog(root).unwrap();
    assert_eq!(c.integration, Some(Integration::Merge));
    assert_eq!(c.conflicts, ["file.txt"]);
    assert_eq!(
        workflow::prepare(root, Operation::Continue),
        Err(Error::Invalid)
    );
    let reviewed = workflow::prepare(
        root,
        Operation::Resolve {
            path: "file.txt".into(),
            side: ConflictSide::Theirs,
        },
    )
    .unwrap();
    fs::write(root.join("file.txt"), "manual edit\n").unwrap();
    assert_eq!(reviewed.execute(), Err(Error::Stale));
    execute(
        root,
        Operation::Resolve {
            path: "file.txt".into(),
            side: ConflictSide::Theirs,
        },
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(root.join("file.txt")).unwrap(),
        "topic\n"
    );
    bd_git::stage(root, "file.txt").unwrap();
    execute(root, Operation::Continue).unwrap();
    assert!(workflow::catalog(root).unwrap().integration.is_none());
    assert_eq!(git(root, &["rev-parse", "HEAD^2"]), topic);
    execute(root, Operation::DeleteBranch("topic".into())).unwrap();
    // Rebase into a conflict, abort, then recreate a clean branch and rebase.
    git(root, &["branch", "old-main", &main]);
    git(root, &["switch", "-q", "-c", "other", &base]);
    let other = write_commit(root, "file.txt", "other\n", "Other");
    assert_eq!(
        execute(root, Operation::Rebase("old-main".into())),
        Err(Error::Command)
    );
    assert_eq!(
        workflow::catalog(root).unwrap().integration,
        Some(Integration::Rebase)
    );
    execute(root, Operation::Abort).unwrap();
    assert_eq!(git(root, &["rev-parse", "HEAD"]), other);
    assert_eq!(
        execute(root, Operation::Rebase("old-main".into())),
        Err(Error::Command)
    );
    execute(
        root,
        Operation::Resolve {
            path: "file.txt".into(),
            side: ConflictSide::Theirs,
        },
    )
    .unwrap();
    bd_git::stage(root, "file.txt").unwrap();
    execute(root, Operation::Continue).unwrap();
    assert_eq!(git(root, &["rev-parse", "HEAD^"]), main);
    assert_eq!(
        fs::read_to_string(root.join("file.txt")).unwrap(),
        "other\n"
    );
    git(root, &["switch", "-q", "-c", "skip-topic", &base]);
    write_commit(root, "file.txt", "skip conflict\n", "Skip");
    assert_eq!(
        execute(root, Operation::Rebase("old-main".into())),
        Err(Error::Command)
    );
    execute(root, Operation::Skip).unwrap();
    assert_eq!(git(root, &["rev-parse", "HEAD"]), main);

    git(root, &["switch", "-q", "-c", "clean-topic", &base]);
    write_commit(root, "extra.txt", "extra\n", "Extra");
    execute(root, Operation::Rebase("old-main".into())).unwrap();
    assert_eq!(git(root, &["rev-parse", "HEAD^"]), main);
    let extra = git(root, &["rev-parse", "HEAD"]);
    git(root, &["switch", "-q", "main"]);
    execute(root, Operation::CherryPick(extra.clone())).unwrap();
    assert!(root.join("extra.txt").exists());
    let current = git(root, &["rev-parse", "HEAD"]);
    execute(root, Operation::Revert(current)).unwrap();
    assert!(!root.join("extra.txt").exists());
}

#[test]
fn reviewed_hunk_unstage_keeps_worktree_and_editor_refuses_symlink() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let base = (0..30).map(|i| format!("line {i}\n")).collect::<String>();
    write_commit(root, "long.txt", &base, "Long");
    let edited = base
        .replace("line 1\n", "first changed\n")
        .replace("line 25\n", "last changed\n");
    fs::write(root.join("long.txt"), &edited).unwrap();
    let diff = bd_git::diff_file(root, "long.txt", Comparison::Worktree, 3).unwrap();
    assert_eq!(diff.hunks.len(), 2);
    bd_git::stage_hunk(root, &diff, 0).unwrap();
    let staged = bd_git::diff_file(root, "long.txt", Comparison::Staged, 3).unwrap();
    bd_git::unstage_hunk(root, &staged, 0).unwrap();
    assert_eq!(git(root, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(fs::read_to_string(root.join("long.txt")).unwrap(), edited);
    assert_eq!(bd_git::unstage_hunk(root, &staged, 0), Err(Error::Stale));
    assert_eq!(
        bd_git::editable_file(root, "long.txt").unwrap(),
        root.join("long.txt")
    );
    std::os::unix::fs::symlink("long.txt", root.join("link.txt")).unwrap();
    assert_eq!(bd_git::editable_file(root, "link.txt"), Err(Error::Invalid));
}
