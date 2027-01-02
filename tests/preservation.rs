//! Data preservation across review, recovery and concurrent Git writes.
mod common;
use bd_git::{
    stage, stage_all,
    workflow::{Operation, catalog},
};
use common::*;
use std::fs;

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
