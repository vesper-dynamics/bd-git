//! Questions an operation needs answered before it can be prepared.
use super::*;
use crate::{CloneOptions, refs::check_name, repository::short};

/// The value of one field. Clients change it as the person types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// One line.
    Line(String),
    /// Several lines.
    Text(String),
    /// A file or folder. `~/` and paths relative to the repository work.
    Path(String),
    /// Yes or no.
    Toggle(bool),
    /// One of several names.
    Choice {
        /// What can be chosen.
        options: Vec<String>,
        /// Position of the chosen one.
        selected: usize,
    },
}

/// One question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// What is asked.
    pub label: &'static str,
    /// The answer so far.
    pub input: Input,
}

/// A few questions with one outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form {
    /// What will happen, in a few words.
    pub title: String,
    /// The questions in order.
    pub fields: Vec<Field>,
    purpose: Purpose,
    /// Relative paths start here. Its bytes never pass through a text field.
    base: PathBuf,
}

/// What a completed form asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Prepare this operation and show its review.
    Operation(Operation),
    /// Call [`init`](crate::init).
    Init {
        /// Folder to turn into a repository.
        directory: PathBuf,
        /// Name of its first branch.
        branch: String,
    },
    /// Call [`clone`](fn@crate::clone).
    Clone(CloneOptions),
    /// Write [`export`](crate::export) to a new file, never over another one.
    Export {
        /// What to export.
        source: PatchSource,
        /// File to create.
        file: PathBuf,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Purpose {
    Init,
    Clone,
    Commit,
    Reword(String),
    Stash,
    Branch(Option<String>),
    BranchRename(String),
    Upstream(String, Option<String>),
    Tag(String),
    RemoteAdd,
    RemoteRename(String),
    RemoteSetUrl(String),
    WorktreeAdd,
    Apply,
    Export(PatchSource),
}

const NONE: &str = "None";

fn field(label: &'static str, input: Input) -> Field {
    Field { label, input }
}

fn line(label: &'static str, value: &str) -> Field {
    field(label, Input::Line(value.to_owned()))
}

impl Form {
    /// Ask for a folder to start a repository in.
    pub fn init(base: &Path) -> Self {
        Self::new(Purpose::Init, base, &Catalog::default())
    }

    /// Ask for a repository to copy.
    pub fn clone_repository(base: &Path) -> Self {
        Self::new(Purpose::Clone, base, &Catalog::default())
    }

    /// Ask for the message of a new commit.
    pub fn commit(root: &Path) -> Self {
        Self::new(Purpose::Commit, root, &Catalog::default())
    }

    pub(super) fn new(purpose: Purpose, root: &Path, catalog: &Catalog) -> Self {
        let text = |value: &str| Input::Text(value.to_owned());
        let path = |value: &str| Input::Path(value.to_owned());
        let (title, fields) = match &purpose {
            Purpose::Init => (
                "Create repository".into(),
                vec![field("Folder", path("")), line("First branch", "main")],
            ),
            Purpose::Clone => (
                "Clone repository".into(),
                vec![
                    line("URL or path", ""),
                    field("Folder (optional)", path("")),
                    line("Branch (optional)", ""),
                ],
            ),
            Purpose::Commit => ("Commit".into(), vec![field("Message", text(""))]),
            Purpose::Reword(message) => (
                "Change last commit message".into(),
                vec![field("Message", text(message))],
            ),
            Purpose::Stash => (
                "Stash changes".into(),
                vec![
                    line("Description (optional)", ""),
                    field("Include untracked files", Input::Toggle(false)),
                ],
            ),
            Purpose::Branch(start) => {
                let from = match start {
                    Some(id) if crate::repository::valid_id(id) => format!(" at {}", short(id)),
                    Some(name) => format!(" from {name}"),
                    None => String::new(),
                };
                let mut fields = vec![line("Name", "")];
                if start.is_none() && catalog.head.is_some() {
                    fields.push(line("Start at (optional)", ""));
                }
                if catalog.head.is_some() {
                    fields.push(field("Switch to it", Input::Toggle(true)));
                }
                (format!("Create branch{from}"), fields)
            }
            Purpose::BranchRename(name) => (format!("Rename {name}"), vec![line("New name", name)]),
            Purpose::Upstream(name, current) => {
                let mut options = vec![NONE.to_owned()];
                options.extend(catalog.remote_branches.iter().cloned());
                let selected = current
                    .as_ref()
                    .and_then(|c| options.iter().position(|o| o == c));
                let selected = selected.unwrap_or(0);
                (
                    format!("Choose what {name} follows"),
                    vec![field("Remote branch", Input::Choice { options, selected })],
                )
            }
            Purpose::Tag(id) => (
                format!("Create tag at {}", short(id)),
                vec![line("Name", ""), field("Message (optional)", text(""))],
            ),
            Purpose::RemoteAdd => (
                "Add remote".into(),
                vec![
                    line(
                        "Name",
                        if catalog.remotes.is_empty() {
                            "origin"
                        } else {
                            ""
                        },
                    ),
                    line("URL or path", ""),
                ],
            ),
            Purpose::RemoteRename(name) => (format!("Rename {name}"), vec![line("New name", name)]),
            Purpose::RemoteSetUrl(name) => {
                // A shown address never reveals a password, so one that holds a
                // password has to be entered again.
                let shown = remote_url(root, name).ok().and_then(|url| {
                    let exact = url.as_os_string().into_string().ok()?;
                    (exact == url.to_string()).then_some(exact)
                });
                (
                    format!("Change address of {name}"),
                    vec![line("URL or path", &shown.unwrap_or_default())],
                )
            }
            Purpose::WorktreeAdd => (
                "Add worktree".into(),
                vec![
                    field("Folder", path("../")),
                    line("Branch", ""),
                    field("Create this branch", Input::Toggle(true)),
                ],
            ),
            Purpose::Apply => (
                "Apply patch file".into(),
                vec![
                    field("Patch file", path("")),
                    field("Stage the result", Input::Toggle(false)),
                ],
            ),
            Purpose::Export(source) => {
                let (title, name) = match source {
                    PatchSource::Worktree => {
                        ("Export unstaged changes".into(), "changes.patch".into())
                    }
                    PatchSource::Staged => ("Export staged changes".into(), "staged.patch".into()),
                    PatchSource::Commit(id) => (
                        format!("Export {} as patch", short(id)),
                        format!("{}.patch", short(id)),
                    ),
                };
                (title, vec![field("New file", path(&format!("../{name}")))])
            }
        };
        Self {
            title,
            fields,
            purpose,
            base: root.to_owned(),
        }
    }

    fn text(&self, index: usize) -> &str {
        match self.fields.get(index).map(|f| &f.input) {
            Some(Input::Line(value) | Input::Path(value)) => value.trim(),
            Some(Input::Text(value)) => value,
            Some(Input::Choice { options, selected }) => options
                .get(*selected)
                .map(String::as_str)
                .unwrap_or_default(),
            _ => "",
        }
    }

    fn optional(&self, index: usize) -> Option<String> {
        Some(self.text(index).to_owned()).filter(|text| !text.trim().is_empty())
    }

    fn on(&self, index: usize) -> bool {
        matches!(
            self.fields.get(index),
            Some(Field {
                input: Input::Toggle(true),
                ..
            })
        )
    }

    /// Absolute path without `.` and `..`.
    fn path(&self, index: usize) -> Result<PathBuf, Error> {
        let text = self.text(index);
        if text.is_empty() {
            return Err(Error::refused("Choose a file or folder."));
        }
        Ok(resolve(&self.base, text))
    }

    /// Turn the answers into a request. [`Error::Refused`] says what is
    /// missing; the form stays as it is. Only a chosen patch file is read.
    pub fn submit(&self) -> Result<Request, Error> {
        let name = |index: usize| {
            let text = self.text(index);
            if text.is_empty() {
                return Err(Error::refused("Enter a name."));
            }
            check_name(text).map(|()| text.to_owned())
        };
        let operation = match &self.purpose {
            Purpose::Init => {
                return Ok(Request::Init {
                    directory: self.path(0)?,
                    branch: name(1)?,
                });
            }
            Purpose::Clone => {
                let text = self.text(0);
                // A local path may be relative too; a URL never is.
                let local = text.starts_with(['.', '~']) && !text.contains("://");
                let url = if local {
                    RemoteUrl::new(resolve(&self.base, text))?
                } else {
                    RemoteUrl::new(text)?
                };
                let directory = match self.optional(1) {
                    Some(_) => self.path(1)?,
                    None => {
                        let name = url.folder_name();
                        self.base
                            .join(name.ok_or_else(|| Error::refused("Choose a folder."))?)
                    }
                };
                return Ok(Request::Clone(CloneOptions {
                    url,
                    directory,
                    branch: self.optional(2),
                }));
            }
            Purpose::Export(source) => {
                return Ok(Request::Export {
                    source: source.clone(),
                    file: self.path(0)?,
                });
            }
            Purpose::Commit | Purpose::Reword(_) => {
                let message = self
                    .optional(0)
                    .ok_or_else(|| Error::refused("Write a message first."))?;
                match self.purpose {
                    Purpose::Commit => Operation::Commit(message),
                    _ => Operation::Amend(Some(message)),
                }
            }
            Purpose::Stash => Operation::StashSave {
                message: self.optional(0),
                untracked: self.on(1),
            },
            Purpose::Branch(start) => Operation::CreateBranch {
                name: name(0)?,
                start: start.clone().or_else(|| match self.fields.get(1)?.input {
                    Input::Line(_) => self.optional(1),
                    _ => None,
                }),
                // The first branch of an empty repository is always switched to.
                switch: self.fields.len() == 1 || self.on(self.fields.len() - 1),
            },
            Purpose::BranchRename(from) => Operation::RenameBranch {
                from: from.clone(),
                to: name(0)?,
            },
            Purpose::Upstream(branch, _) => Operation::SetUpstream {
                branch: branch.clone(),
                upstream: self.optional(0).filter(|name| name != NONE),
            },
            Purpose::Tag(commit) => Operation::TagCreate {
                name: name(0)?,
                commit: commit.clone(),
                message: self.optional(1),
            },
            Purpose::RemoteAdd => Operation::RemoteAdd {
                name: name(0)?,
                url: RemoteUrl::new(self.text(1))?,
            },
            Purpose::RemoteRename(from) => Operation::RemoteRename {
                from: from.clone(),
                to: name(0)?,
            },
            Purpose::RemoteSetUrl(remote) => Operation::RemoteSetUrl {
                name: remote.clone(),
                url: RemoteUrl::new(self.text(0))?,
            },
            Purpose::WorktreeAdd => Operation::WorktreeAdd {
                path: self.path(0)?,
                branch: name(1)?,
                create: self.on(2),
            },
            Purpose::Apply => Operation::ApplyPatch {
                patch: patch_file(&self.path(0)?)?,
                stage: self.on(1),
            },
        };
        Ok(Request::Operation(operation))
    }
}

fn resolve(base: &Path, text: &str) -> PathBuf {
    let home = text
        .strip_prefix('~')
        .filter(|rest| rest.is_empty() || rest.starts_with('/'));
    let joined = match (home, std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest.trim_start_matches('/')),
        _ => base.join(text),
    };
    let mut path = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::ParentDir => {
                path.pop();
            }
            Component::CurDir => {}
            other => path.push(other),
        }
    }
    path
}

fn patch_file(path: &Path) -> Result<Vec<u8>, Error> {
    const LIMIT: u64 = 64 * 1024 * 1024;
    let failed =
        |error: std::io::Error| Error::refused(format!("This file cannot be read: {error}"));
    let metadata = std::fs::metadata(path).map_err(failed)?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return Err(Error::refused("Choose a patch file of at most 64 MiB."));
    }
    std::fs::read(path).map_err(failed)
}
