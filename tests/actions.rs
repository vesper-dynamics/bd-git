//! Everything a client can offer must lead to something the engine accepts.
mod common;
use bd_git::{
    Error, Execution, Prompts, Snapshot,
    actions::{Action, Field, Form, Input, Intent, Request, Target, actions},
    conflict, inspect, stage,
    workflow::{Catalog, Operation, catalog, prepare},
};
use common::*;
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

fn state(root: &Path) -> (Snapshot, Catalog) {
    (inspect(root, 50).unwrap(), catalog(root).unwrap())
}

fn answer(form: &mut Form, label: &str, value: &str) {
    let field: &mut Field = form.fields.iter_mut().find(|f| f.label == label).unwrap();
    match &mut field.input {
        Input::Line(text) | Input::Text(text) => *text = value.into(),
        Input::Path(path) => *path = value.into(),
        Input::Toggle(on) => *on = value == "yes",
        Input::Choice { options, selected } => {
            *selected = options.iter().position(|o| o == value).unwrap();
        }
    }
}

/// Walk every list and prepare every operation without running any.
fn walk(root: &Path, target: &Target, seen: &mut Vec<String>) {
    let (snapshot, catalog) = state(root);
    for Action { label, intent } in actions(root, &snapshot, &catalog, target) {
        assert!(!label.chars().any(char::is_control), "{label:?}");
        match intent {
            Intent::Open(next) => walk(root, &next, seen),
            Intent::Run(operation) => match prepare(root, operation) {
                Ok(review) => assert!(!review.title().is_empty() && !review.details().is_empty()),
                Err(Error::Refused(reason)) => assert!(!reason.is_empty(), "{label}"),
                Err(other) => panic!("{label}: {other:?}"),
            },
            Intent::Ask(form) => {
                assert!(!form.fields.is_empty());
                if let Err(error) = form.submit() {
                    refused::<()>(Err(error));
                }
            }
            Intent::Show(_) | Intent::Trash(_) | Intent::Visit(_) => {}
        }
        seen.push(label);
    }
}

#[test]
fn every_offered_action_is_understood() {
    let temp = tempfile::tempdir().unwrap();
    let (_, root) = with_remote(temp.path());
    fs::write(root.join("file.txt"), "stash\n").unwrap();
    execute(&root, stash()).unwrap();
    git(&root, &["tag", "v1"]);
    git(&root, &["branch", "topic"]);
    git(
        &root,
        &["worktree", "add", "-q", "../linked", "-b", "linked"],
    );
    fs::write(root.join("file.txt"), "discard\n").unwrap();
    execute(&root, Operation::Discard(path("file.txt"))).unwrap();
    fs::write(root.join("file.txt"), "changed\n").unwrap();
    fs::write(root.join("new\nline"), "new\n").unwrap();
    let mut seen = Vec::new();
    walk(&root, &Target::Repository, &mut seen);
    for target in state(&root).0.files.into_iter().map(Target::File) {
        walk(&root, &target, &mut seen);
    }
    walk(&root, &Target::Branch("topic".into()), &mut seen);
    walk(
        &root,
        &Target::Commit(git(&root, &["rev-parse", "HEAD"])),
        &mut seen,
    );
    for expected in [
        "Pull origin/main and rebase",
        "Push to origin",
        "Stash changes…",
        "Pop",
        "Delete on origin",
        "Change address of origin…",
        "Add worktree…",
        "Restore",
        "Apply patch file…",
        "Export unstaged changes…",
        "Move new\\nline to Trash",
        "Discard changes in file.txt",
        "Merge topic into main",
        "Rename topic…",
        "Change last commit message…",
    ] {
        assert!(
            seen.iter().any(|label| label == expected),
            "{expected} missing in {seen:#?}"
        );
    }
    // An empty repository and one in the middle of a merge.
    let empty = temp.path().join("empty");
    fs::create_dir(&empty).unwrap();
    git(&empty, &["init", "-q"]);
    walk(&empty, &Target::Repository, &mut Vec::new());
    git(&root, &["restore", "file.txt"]);
    git(&root, &["switch", "-q", "topic"]);
    write_commit(&root, "file.txt", "topic\n", "Topic");
    git(&root, &["switch", "-q", "main"]);
    write_commit(&root, "file.txt", "main\n", "Main");
    stopped(execute(&root, Operation::Merge("topic".into())));
    let mut seen = Vec::new();
    walk(&root, &Target::Repository, &mut seen);
    walk(
        &root,
        &Target::File(state(&root).0.get(&path("file.txt")).unwrap().clone()),
        &mut seen,
    );
    assert!(
        seen.iter().any(|l| l == "Abort merge")
            && seen.iter().any(|l| l.starts_with("Edit conflict"))
    );
    let (snapshot, now) = state(&root);
    let first = actions(&root, &snapshot, &now, &Target::Repository);
    for hidden in ["Push", "Pull", "Continue", "Undo"] {
        assert!(
            !first.iter().any(|a| a.label.starts_with(hidden)),
            "{hidden}"
        );
    }
    assert!(conflict(&root, &path("file.txt")).unwrap().has_markers());
    fs::write(root.join("file.txt"), "both\n").unwrap();
    stage(&root, &path("file.txt")).unwrap();
    let mut seen = Vec::new();
    walk(&root, &Target::Repository, &mut seen);
    assert_eq!(seen[0], "Continue merge");
}

#[test]
fn forms_become_exact_requests() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let mut form = Form::init(&base);
    refused(form.submit());
    answer(&mut form, "Folder", "./a/../new");
    let Request::Init { directory, branch } = form.submit().unwrap() else {
        panic!()
    };
    assert_eq!((directory, branch.as_str()), (base.join("new"), "main"));

    let mut form = Form::clone_repository(&base);
    answer(
        &mut form,
        "URL or path",
        "https://example.invalid/team/tool.git",
    );
    let Request::Clone(options) = form.submit().unwrap() else {
        panic!()
    };
    assert_eq!(
        (options.directory, options.branch),
        (base.join("tool"), None)
    );
    answer(&mut form, "URL or path", "../elsewhere");
    answer(&mut form, "Folder (optional)", "here");
    let Request::Clone(options) = form.submit().unwrap() else {
        panic!()
    };
    assert_eq!(
        options.url.to_string(),
        base.parent().unwrap().join("elsewhere").to_str().unwrap()
    );
    assert_eq!(options.directory, base.join("here"));

    let mut form = Form::commit(&base);
    answer(&mut form, "Message", "  \n ");
    refused(form.submit());
    answer(&mut form, "Message", "One\n\nTwo");
    let commit = Request::Operation(Operation::Commit("One\n\nTwo".into()));
    assert_eq!(form.submit().unwrap(), commit);
}

/// A stand-in server that only accepts one password, never a real account.
#[test]
fn a_prompt_program_answers_and_nobody_waits_without_one() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/x.git", server.local_addr().unwrap());
    let (sender, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let mut buffer = [0; 4096];
            let read = stream.read(&mut buffer).unwrap_or(0);
            let text = String::from_utf8_lossy(&buffer[..read]).into_owned();
            let _ = sender.send(text.to_lowercase().contains("authorization: basic"));
            let _ = stream.write_all(
                b"HTTP/1.1 401 No\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    git(root, &["remote", "add", "origin", &url]);
    git(root, &["config", "http.proxy", ""]);
    git(root, &["config", "credential.helper", ""]);
    let review = prepare(root, fetch("origin")).unwrap();
    failed(review.execute(&mut Execution::new(Prompts::Never)));
    assert!(!received.try_iter().any(|signed_in| signed_in));
    let program = root.join("answer");
    fs::write(
        &program,
        "#!/bin/sh\necho \"$BD_GIT_ASKPASS $1\" >> asked\necho stand-in\n",
    )
    .unwrap();
    fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let review = prepare(root, fetch("origin")).unwrap();
    failed(review.execute(&mut Execution::new(Prompts::Askpass(program))));
    assert!(received.try_iter().any(|signed_in| signed_in));
    let asked = fs::read_to_string(root.join("asked")).unwrap();
    assert!(
        asked.contains("1 Username for") && asked.contains("1 Password for"),
        "{asked}"
    );
}
