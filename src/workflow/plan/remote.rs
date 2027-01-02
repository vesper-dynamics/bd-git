//! Everything that talks to, or configures, a remote.
use super::*;

pub(super) fn sync(root: &Path, c: &Catalog, operation: &Operation) -> Result<Plan, Error> {
    let fetch = |remote: &str, prune: bool| {
        let prune = if prune { "--prune" } else { "--no-prune" };
        network([
            "fetch",
            "--progress",
            prune,
            "--no-recurse-submodules",
            "--",
            remote,
        ])
    };
    let push = [
        "push",
        "--progress",
        "--no-follow-tags",
        "--no-recurse-submodules",
    ];
    match operation {
        Operation::Fetch { remote, prune } => {
            known_remote(c, remote)?;
            let extra = if *prune {
                " Forget branches that were deleted there."
            } else {
                ""
            };
            Ok(Plan::new(
                "Fetch",
                format!("Fetch updates from {remote}. Your files do not change.{extra}"),
                [fetch(remote, *prune)],
            )
            .guard(remote_guard(root, remote)?))
        }
        Operation::Push(remote) => {
            idle(c)?;
            known_remote(c, remote)?;
            let (branch, id) = (branch(c)?, head(c)?);
            check_name(branch)?;
            let follows = c.upstream.as_ref().filter(|u| u.remote == *remote);
            let target =
                follows.map_or_else(|| format!("refs/heads/{branch}"), |u| u.reference.clone());
            let refspec = format!("refs/heads/{branch}:{target}");
            let mut args = push.to_vec();
            if c.upstream.is_none() {
                args.push("--set-upstream");
            }
            args.extend(["--", remote, &refspec]);
            let name = target.trim_start_matches("refs/heads/");
            let extra = if c.upstream.is_none() {
                " and follow it from now on"
            } else {
                ""
            };
            Ok(Plan::new(
                "Push",
                format!(
                    "Publish {branch} ({}) to {remote}/{name}{extra}.",
                    short(id)
                ),
                [network(args)],
            )
            .guard(remote_guard(root, remote)?))
        }
        Operation::ForcePushWithLease => {
            idle(c)?;
            let u = upstream(c)?;
            known_remote(c, &u.remote)?;
            let (branch, id) = (branch(c)?, head(c)?);
            check_name(branch)?;
            if process::lines(root, &["remote", "get-url", "--push", "--all", &u.remote])?.len()
                != 1
            {
                return Err(Error::refused(
                    "This remote pushes to several addresses, so its history is not replaced.",
                ));
            }
            let expected = commit_id(root, "@{upstream}")?;
            let replaced = count(root, "HEAD..@{upstream}")?;
            let lease = format!("--force-with-lease={}:{expected}", u.reference);
            let refspec = format!("refs/heads/{branch}:{}", u.reference);
            let args = push
                .into_iter()
                .chain([lease.as_str(), "--", &u.remote, &refspec]);
            Ok(Plan::new(
                "Replace remote history",
                format!(
                    "Replace {} with your {branch} ({}). This removes {} from the remote branch.\n\nExpected remote commit: {expected}. Refused if the remote moved since your last fetch.",
                    u.label(),
                    short(id),
                    plural(replaced, "commit"),
                ),
                [network(args)],
            )
            .risk(Risk::Permanent)
            .guard(remote_guard(root, &u.remote)?))
        }
        Operation::Pull(mode) => {
            clean(c)?;
            head(c)?;
            let u = upstream(c)?;
            known_remote(c, &u.remote)?;
            let how = match mode {
                PullMode::FastForward => "move forward only if it has no commits of its own",
                PullMode::Merge => "merge the new commits",
                PullMode::Rebase => "replay your own commits on top, which rewrites them",
            };
            Ok(Plan::new(
                "Pull",
                format!("Fetch {} into {}, then {how}.", u.label(), branch(c)?),
                [
                    fetch(&u.remote, false),
                    Step::Join(*mode, u.clone(), guard::tracking(root)?),
                ],
            )
            .guard(remote_guard(root, &u.remote)?))
        }
        _ => Err(Error::Invalid),
    }
}

pub(super) fn tags(root: &Path, c: &Catalog, operation: &Operation) -> Result<Plan, Error> {
    let known = |name: &str| -> Result<String, Error> {
        check_name(name)?;
        if !c.tags.iter().any(|t| t == name) {
            return Err(Error::refused(format!(
                "There is no local tag named {name}."
            )));
        }
        one(
            root,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("refs/tags/{name}"),
            ],
        )
    };
    match operation {
        Operation::TagCreate {
            name,
            commit,
            message: text,
        } => {
            check_name(name)?;
            exact_commit(root, commit)?;
            if c.tags.contains(name) {
                return Err(Error::refused(format!("{name} already exists.")));
            }
            let step = match text.as_deref().filter(|t| !t.trim().is_empty()) {
                Some(text) => with_input(
                    git([
                        "tag",
                        "--annotate",
                        "--cleanup=whitespace",
                        "--file=-",
                        "--",
                        name,
                        commit,
                    ]),
                    message(text)?,
                ),
                None => git(["tag", "--", name, commit]),
            };
            Ok(Plan::new(
                "Create tag",
                format!("Create {name} at {}.", short(commit)),
                [step],
            ))
        }
        Operation::TagDelete(name) => {
            let id = known(name)?;
            let mut steps = match commit_id(root, &id) {
                Ok(commit) => orphan(
                    root,
                    &commit,
                    &format!("tag-{name}"),
                    Some(("--tags", name)),
                )?,
                Err(_) => Vec::new(),
            };
            steps.push(git(["tag", "--delete", "--", name]));
            Ok(Plan::new(
                "Delete tag",
                format!("Delete {name} ({}) here. Tags on remotes stay.", short(&id)),
                steps,
            )
            .risk(Risk::Removes)
            .guard([hash(id.as_bytes())]))
        }
        Operation::TagPush { remote, name } | Operation::TagDeleteRemote { remote, name } => {
            known_remote(c, remote)?;
            let id = known(name)?;
            let delete = matches!(operation, Operation::TagDeleteRemote { .. });
            let refspec = if delete {
                format!(":refs/tags/{name}")
            } else {
                format!("refs/tags/{name}:refs/tags/{name}")
            };
            let step = network([
                "push",
                "--progress",
                "--no-follow-tags",
                "--no-recurse-submodules",
                "--",
                remote,
                &refspec,
            ]);
            let mut guard = remote_guard(root, remote)?;
            guard.push(hash(id.as_bytes()));
            Ok(if delete {
                Plan::new(
                    "Delete remote tag",
                    format!("Delete {name} on {remote} for everyone. Your local tag stays."),
                    [step],
                )
                .risk(Risk::Permanent)
            } else {
                Plan::new(
                    "Push tag",
                    format!("Publish {name} ({}) to {remote}.", short(&id)),
                    [step],
                )
            }
            .guard(guard))
        }
        _ => Err(Error::Invalid),
    }
}

pub(super) fn remotes(root: &Path, c: &Catalog, operation: &Operation) -> Result<Plan, Error> {
    let free = |name: &str| {
        check_name(name)?;
        if c.remotes.iter().any(|r| r == name) {
            return Err(Error::refused(format!("{name} already exists.")));
        }
        Ok(())
    };
    match operation {
        Operation::RemoteAdd { name, url } => {
            free(name)?;
            let args = ["remote", "add", "--", name]
                .map(OsString::from)
                .into_iter()
                .chain([url.as_os_string()]);
            Ok(Plan::new(
                "Add remote",
                format!("Add {name} at {url}. Nothing is fetched yet."),
                [git(args)],
            ))
        }
        Operation::RemoteSetUrl { name, url } => {
            known_remote(c, name)?;
            let args = ["remote", "set-url", "--", name]
                .map(OsString::from)
                .into_iter()
                .chain([url.as_os_string()]);
            Ok(Plan::new(
                "Change remote address",
                format!("{name} will use {url}."),
                [git(args)],
            )
            .guard(remote_guard(root, name)?))
        }
        Operation::RemoteRename { from, to } => {
            known_remote(c, from)?;
            free(to)?;
            Ok(Plan::new(
                "Rename remote",
                format!("Rename {from} to {to}, with its fetched branches."),
                [git(["remote", "rename", "--no-progress", "--", from, to])],
            )
            .guard(remote_guard(root, from)?))
        }
        Operation::RemoteRemove(name) => {
            known_remote(c, name)?;
            Ok(Plan::new("Remove remote", format!("Forget {name}, its address and its fetched branches here. The remote itself does not change."), [git(["remote", "remove", "--", name])])
                .risk(Risk::Removes)
                .guard(remote_guard(root, name)?))
        }
        _ => Err(Error::Invalid),
    }
}
