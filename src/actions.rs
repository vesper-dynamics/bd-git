//! What a person can do with a selection, shared by every client.
//!
//! A client shows [`actions`] for what is selected and carries out the chosen
//! [`Intent`]. Questions are described as a [`Form`], so clients only draw the
//! fields and hand back the answers. Nothing here changes a repository.
use crate::{
    ChangeKind, Error, FileEntry, HistoryOptions, PatchSource, RemoteUrl, RepoPath, Snapshot,
    workflow::{
        Catalog, ConflictSide, Integration, Operation, PullMode, Recovery, Stash, Worktree,
        remote_url,
    },
};
use std::path::{Component, Path, PathBuf};

mod form;
use form::Purpose;
pub use form::{Field, Form, Input, Request};

/// Something that can be selected or opened as a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The repository as a whole, including the lists below.
    Repository,
    /// One changed file.
    File(FileEntry),
    /// One local branch.
    Branch(String),
    /// One commit by its exact ID.
    Commit(String),
    /// Every cached branch of every remote.
    RemoteBranches,
    /// One cached remote branch, such as `origin/main`.
    RemoteBranch(String),
    /// Every stash.
    Stashes,
    /// One stash.
    Stash(Stash),
    /// Every tag.
    Tags,
    /// One local tag.
    Tag(String),
    /// Every remote.
    Remotes,
    /// One remote.
    Remote(String),
    /// Every worktree.
    Worktrees,
    /// One worktree.
    Worktree(Worktree),
    /// All work kept before it was removed.
    Recoveries,
    /// One kept copy.
    Recovery(Recovery),
}

/// Something to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    /// Everything one commit changed, by exact ID.
    Commit(String),
    /// Everything a stash or kept copy holds, by exact ID.
    Stash(String),
    /// Commits of another reference or of one file.
    History(HistoryOptions),
    /// The versions of a conflicted file, to edit the result.
    Conflict(RepoPath),
}

/// What choosing an action means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Intent {
    /// Prepare this operation and show its review.
    Run(Operation),
    /// Ask first, then follow [`Form::submit`].
    Ask(Form),
    /// Show something without changing anything.
    Show(View),
    /// List the actions of another target.
    Open(Target),
    /// Confirm, then move the file from
    /// [`untracked_file`](crate::untracked_file) to the Trash.
    Trash(RepoPath),
    /// Open another worktree.
    Visit(PathBuf),
}

/// One choice in a menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    /// What it does and to what, free of control characters.
    pub label: String,
    /// What to do when chosen.
    pub intent: Intent,
}

/// Collects labelled choices.
struct Menu(Vec<Action>);

impl Menu {
    fn add(&mut self, label: impl Into<String>, intent: Intent) {
        let label = crate::path::escape(label.into().as_bytes());
        self.0.push(Action { label, intent });
    }

    fn run(&mut self, label: impl Into<String>, operation: Operation) {
        self.add(label, Intent::Run(operation));
    }

    fn ask(&mut self, purpose: Purpose, root: &Path, catalog: &Catalog) {
        // A new repository belongs beside this one, not inside it.
        let base = match purpose {
            Purpose::Clone | Purpose::Init => root.parent().unwrap_or(root),
            _ => root,
        };
        let form = Form::new(purpose, base, catalog);
        self.add(format!("{}…", form.title), Intent::Ask(form));
    }

    fn open(&mut self, name: &str, count: usize, target: Target) {
        if count > 0 {
            self.add(format!("{name} ({count})"), Intent::Open(target));
        }
    }
}

/// Everything that makes sense for `target` right now, most relevant first.
/// Git may still refuse; its reason appears when the operation is prepared.
pub fn actions(
    root: &Path,
    snapshot: &Snapshot,
    catalog: &Catalog,
    target: &Target,
) -> Vec<Action> {
    let mut menu = Menu(Vec::new());
    let m = &mut menu;
    let idle = catalog.integration.is_none() && catalog.conflicts.is_empty();
    let born = catalog.head.is_some();
    match target {
        Target::Repository => repository(m, root, snapshot, catalog),
        Target::File(entry) => file(m, entry, born),
        Target::Branch(name) => branch(m, root, snapshot, catalog, name),
        Target::Commit(id) => commit(m, root, catalog, id),
        Target::RemoteBranches => {
            for name in &catalog.remote_branches {
                m.add(name, Intent::Open(Target::RemoteBranch(name.clone())));
            }
        }
        Target::RemoteBranch(name) => {
            if idle {
                m.run(
                    format!("Check out {name}"),
                    Operation::TrackRemote(name.clone()),
                );
                join(m, catalog, name);
            }
            m.add(
                format!("History of {name}"),
                history(&format!("refs/remotes/{name}")),
            );
            if let Some(branch) = &catalog.branch {
                m.run(
                    format!("Let {branch} follow {name}"),
                    Operation::SetUpstream {
                        branch: branch.clone(),
                        upstream: Some(name.clone()),
                    },
                );
            }
        }
        Target::Stashes => {
            for stash in &catalog.stashes {
                let label = format!("{}: {}", stash.selector, stash.summary);
                m.add(label, Intent::Open(Target::Stash(stash.clone())));
            }
        }
        Target::Stash(stash) => {
            m.add("Show changes", Intent::Show(View::Stash(stash.id.clone())));
            m.run("Apply and keep", Operation::StashApply(stash.clone()));
            m.run("Pop", Operation::StashPop(stash.clone()));
            m.run("Drop", Operation::StashDrop(stash.clone()));
        }
        Target::Tags => {
            for name in &catalog.tags {
                m.add(name, Intent::Open(Target::Tag(name.clone())));
            }
        }
        Target::Tag(name) => {
            m.add(
                format!("History of {name}"),
                history(&format!("refs/tags/{name}")),
            );
            for remote in &catalog.remotes {
                let (remote, name) = (remote.clone(), name.clone());
                m.run(
                    format!("Push to {remote}"),
                    Operation::TagPush { remote, name },
                );
            }
            m.run("Delete here", Operation::TagDelete(name.clone()));
            for remote in &catalog.remotes {
                let (remote, name) = (remote.clone(), name.clone());
                m.run(
                    format!("Delete on {remote}"),
                    Operation::TagDeleteRemote { remote, name },
                );
            }
        }
        Target::Remotes => {
            for name in &catalog.remotes {
                m.add(name, Intent::Open(Target::Remote(name.clone())));
            }
            m.ask(Purpose::RemoteAdd, root, catalog);
        }
        Target::Remote(name) => {
            m.run("Fetch", fetch(name, false));
            m.run("Fetch and forget deleted branches", fetch(name, true));
            if idle && born && catalog.branch.is_some() {
                m.run("Push", Operation::Push(name.clone()));
            }
            m.ask(Purpose::RemoteRename(name.clone()), root, catalog);
            m.ask(Purpose::RemoteSetUrl(name.clone()), root, catalog);
            m.run("Remove", Operation::RemoteRemove(name.clone()));
        }
        Target::Worktrees => {
            for worktree in &catalog.worktrees {
                let name = crate::path::escape(worktree.path.as_os_str().as_encoded_bytes());
                let state = match worktree {
                    Worktree { current: true, .. } => "open here",
                    Worktree { missing: true, .. } => "missing",
                    Worktree {
                        locked: Some(_), ..
                    } => "locked",
                    Worktree {
                        branch: Some(branch),
                        ..
                    } => branch,
                    _ => "no branch",
                };
                m.add(
                    format!("{name} ({state})"),
                    Intent::Open(Target::Worktree(worktree.clone())),
                );
            }
            if born {
                m.ask(Purpose::WorktreeAdd, root, catalog);
            }
            if catalog.worktrees.iter().any(|w| w.missing) {
                m.run("Forget missing worktrees", Operation::WorktreePrune);
            }
        }
        Target::Worktree(worktree) => {
            let path = worktree.path.clone();
            if !worktree.current && !worktree.missing {
                m.add("Open", Intent::Visit(path.clone()));
            }
            if !worktree.main {
                if worktree.locked.is_some() {
                    m.run("Unlock", Operation::WorktreeUnlock(path));
                } else {
                    m.run("Lock", Operation::WorktreeLock(path.clone()));
                    if !worktree.current && !worktree.missing {
                        m.run("Remove", Operation::WorktreeRemove(path));
                    }
                }
            }
        }
        Target::Recoveries => {
            for kept in &catalog.recoveries {
                m.add(&kept.reason, Intent::Open(Target::Recovery(kept.clone())));
            }
        }
        Target::Recovery(kept) => {
            m.add("Show changes", Intent::Show(View::Stash(kept.id.clone())));
            m.run("Restore", Operation::Restore(kept.clone()));
            m.run("Delete for good", Operation::Forget(kept.clone()));
        }
    }
    menu.0
}

fn history(reference: &str) -> Intent {
    Intent::Show(View::History(HistoryOptions {
        reference: Some(reference.to_owned()),
        ..HistoryOptions::new(100)
    }))
}

fn fetch(remote: &str, prune: bool) -> Operation {
    Operation::Fetch {
        remote: remote.to_owned(),
        prune,
    }
}

fn join(m: &mut Menu, catalog: &Catalog, name: &str) {
    if let Some(current) = catalog.branch.as_deref().filter(|current| *current != name) {
        m.run(
            format!("Merge {name} into {current}"),
            Operation::Merge(name.to_owned()),
        );
        m.run(
            format!("Rebase {current} onto {name}"),
            Operation::Rebase(name.to_owned()),
        );
    }
}

fn repository(m: &mut Menu, root: &Path, snapshot: &Snapshot, catalog: &Catalog) {
    let born = catalog.head.is_some();
    if let Some(integration) = catalog.integration {
        let name = integration.name();
        if catalog.conflicts.is_empty() {
            m.run(format!("Continue {name}"), Operation::Continue);
        }
        m.run(format!("Abort {name}"), Operation::Abort);
        if integration != Integration::Merge {
            m.run(format!("Skip this commit of the {name}"), Operation::Skip);
        }
    } else if catalog.conflicts.is_empty() {
        if let Some(upstream) = catalog.upstream.as_ref().filter(|_| born) {
            let label = upstream.label();
            m.run(
                format!("Pull {label}, fast-forward only"),
                Operation::Pull(PullMode::FastForward),
            );
            m.run(
                format!("Pull {label} and merge"),
                Operation::Pull(PullMode::Merge),
            );
            m.run(
                format!("Pull {label} and rebase"),
                Operation::Pull(PullMode::Rebase),
            );
        }
        for remote in &catalog.remotes {
            m.run(format!("Fetch {remote}"), fetch(remote, false));
            if born && catalog.branch.is_some() {
                m.run(format!("Push to {remote}"), Operation::Push(remote.clone()));
            }
        }
        if let Some((ahead, behind)) = catalog.divergence {
            if behind > 0 {
                m.run("Merge fetched upstream", Operation::MergeUpstream);
                m.run("Rebase onto fetched upstream", Operation::RebaseUpstream);
            }
            if ahead > 0 && behind > 0 {
                m.run("Replace remote history", Operation::ForcePushWithLease);
            }
        }
        if snapshot.status.staged > 0 {
            m.ask(Purpose::Commit, root, catalog);
            if born {
                m.run("Add staged changes to last commit", Operation::Amend(None));
            }
        }
        if let Some(head) = &catalog.head {
            let last = snapshot.commits.iter().find(|commit| commit.id == *head);
            if let Some(last) = last {
                m.ask(Purpose::Reword(last.message.clone()), root, catalog);
                if last.parents.len() == 1 && catalog.branch.is_some() {
                    m.run("Undo last commit", Operation::UndoCommit);
                }
            }
            if !catalog.clean {
                m.ask(Purpose::Stash, root, catalog);
            }
        }
        m.ask(Purpose::Branch(None), root, catalog);
    }
    m.open("Stashes", catalog.stashes.len(), Target::Stashes);
    m.open(
        "Remote branches",
        catalog.remote_branches.len(),
        Target::RemoteBranches,
    );
    m.open("Tags", catalog.tags.len(), Target::Tags);
    m.add(
        format!("Remotes ({})", catalog.remotes.len()),
        Intent::Open(Target::Remotes),
    );
    m.open("Worktrees", catalog.worktrees.len(), Target::Worktrees);
    m.open("Recovery", catalog.recoveries.len(), Target::Recoveries);
    m.ask(Purpose::Apply, root, catalog);
    if snapshot
        .files
        .iter()
        .any(|f| f.worktree.is_some() && !f.is_untracked())
    {
        m.ask(Purpose::Export(PatchSource::Worktree), root, catalog);
    }
    if snapshot.status.staged > 0 {
        m.ask(Purpose::Export(PatchSource::Staged), root, catalog);
    }
    m.ask(Purpose::Clone, root, catalog);
    m.ask(Purpose::Init, root, catalog);
}

fn file(m: &mut Menu, entry: &FileEntry, born: bool) {
    let path = &entry.path;
    if entry.is_conflicted() {
        m.add(
            format!("Edit conflict in {path}"),
            Intent::Show(View::Conflict(path.clone())),
        );
        for (side, name) in [
            (ConflictSide::Ours, "ours"),
            (ConflictSide::Theirs, "theirs"),
        ] {
            let path = path.clone();
            m.run(
                format!("Use “{name}” for {path}"),
                Operation::Resolve { path, side },
            );
        }
        for (label, with_markers) in [("Mark resolved", false), ("Mark resolved as it is", true)] {
            let path = path.clone();
            m.run(
                format!("{label}: {path}"),
                Operation::MarkResolved { path, with_markers },
            );
        }
    } else if entry.is_untracked() {
        m.add(format!("Move {path} to Trash"), Intent::Trash(path.clone()));
    } else if entry
        .worktree
        .is_some_and(|change| change != ChangeKind::Untracked)
    {
        m.run(
            format!("Discard changes in {path}"),
            Operation::Discard(path.clone()),
        );
    }
    if born && !entry.is_untracked() {
        let options = HistoryOptions {
            path: Some(entry.original.as_ref().unwrap_or(path).clone()),
            ..HistoryOptions::new(100)
        };
        m.add(
            format!("History of {path}"),
            Intent::Show(View::History(options)),
        );
    }
}

fn branch(m: &mut Menu, root: &Path, snapshot: &Snapshot, catalog: &Catalog, name: &str) {
    let Some(branch) = snapshot.branches.iter().find(|b| b.name == name) else {
        return;
    };
    let idle = catalog.integration.is_none() && catalog.conflicts.is_empty();
    if idle && !branch.current {
        m.run(
            format!("Switch to {name}"),
            Operation::SwitchBranch(name.into()),
        );
        join(m, catalog, name);
    }
    m.add(
        format!("History of {name}"),
        history(&format!("refs/heads/{name}")),
    );
    if idle {
        m.ask(Purpose::Branch(Some(name.into())), root, catalog);
    }
    m.ask(Purpose::BranchRename(name.into()), root, catalog);
    if !catalog.remote_branches.is_empty() {
        m.ask(
            Purpose::Upstream(name.into(), branch.upstream.clone()),
            root,
            catalog,
        );
    }
    if !branch.current {
        for (label, unmerged) in [("Delete", false), ("Delete even if unmerged:", true)] {
            let operation = Operation::DeleteBranch {
                name: name.into(),
                unmerged,
            };
            m.run(format!("{label} {name}"), operation);
        }
    }
}

fn commit(m: &mut Menu, root: &Path, catalog: &Catalog, id: &str) {
    let short = crate::repository::short(id);
    m.add(
        format!("Show {short}"),
        Intent::Show(View::Commit(id.into())),
    );
    if catalog.integration.is_none() && catalog.conflicts.is_empty() {
        if catalog.head.as_deref() != Some(id) {
            m.run(
                format!("Cherry-pick {short}"),
                Operation::CherryPick(id.into()),
            );
        }
        m.run(format!("Revert {short}"), Operation::Revert(id.into()));
        m.ask(Purpose::Branch(Some(id.into())), root, catalog);
        m.run(
            format!("Look at {short} without a branch"),
            Operation::SwitchCommit(id.into()),
        );
    }
    m.ask(Purpose::Tag(id.into()), root, catalog);
    m.ask(
        Purpose::Export(PatchSource::Commit(id.into())),
        root,
        catalog,
    );
}
