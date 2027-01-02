//! The only place that starts Git for the typed engine.
//!
//! Reads are bounded and never write. Operations stream their output, keep the
//! end of it for an error message, and stop politely when cancelled.
use crate::Error;
use rustix::{
    process::{Pid, Signal, kill_process, kill_process_group},
    termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcsetattr},
};
use std::{
    ffi::{OsStr, OsString},
    io::{Read, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    time::{Duration, Instant},
};

pub(crate) const READ_LIMIT: usize = 8 * 1024 * 1024;
/// Makes Git take paths as they are. Only steps that name a path use it: hooks
/// would inherit it, and `git stash --include-untracked` leaves files behind.
pub(crate) const LITERAL: &str = "--literal-pathspecs";
const TAIL: usize = 16 * 1024;
const POLL: Duration = Duration::from_millis(20);
/// Git removes its locks and partial files on a polite stop. Give it time.
const GRACE: Duration = Duration::from_secs(5);

/// Set in the environment of a [`Prompts::Askpass`] program, so that a client
/// can name itself and tell a question from an ordinary start.
pub const ASKPASS: &str = "BD_GIT_ASKPASS";

/// How Git may ask for a password or passphrase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prompts {
    /// Use the controlling terminal. The caller has released it.
    Terminal,
    /// Run this program with the question as its argument and read the answer
    /// from its output. Failure means there is none. [`ASKPASS`] is set for it.
    Askpass(PathBuf),
    /// Fail instead of asking.
    Never,
}

type Output<'a> = Box<dyn FnMut(&[u8]) + 'a>;

/// How one operation talks to its caller while Git runs.
pub struct Execution<'a> {
    prompts: Prompts,
    output: Output<'a>,
    cancelled: Box<dyn Fn() -> bool + 'a>,
}

impl<'a> Execution<'a> {
    /// Discard output and never cancel.
    pub fn new(prompts: Prompts) -> Self {
        Self {
            prompts,
            output: Box::new(|_| {}),
            cancelled: Box::new(|| false),
        }
    }

    /// Receive Git's progress and messages as they arrive. The bytes are untrusted.
    pub fn with_output(mut self, output: impl FnMut(&[u8]) + 'a) -> Self {
        self.output = Box::new(output);
        self
    }

    /// Stop Git once `cancelled` returns true, and keep returning true. Steps that change the worktree
    /// finish first, so a stop cannot leave them half done.
    pub fn with_cancel(mut self, cancelled: impl Fn() -> bool + 'a) -> Self {
        self.cancelled = Box::new(cancelled);
        self
    }

    pub(crate) fn check(&self) -> Result<(), Error> {
        if (self.cancelled)() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// One Git invocation in an explicit directory, free of inherited redirection.
pub(crate) fn command(directory: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(directory);
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_PREFIX",
    ] {
        command.env_remove(name);
    }
    command
}

fn reader(root: &Path, args: &[impl AsRef<OsStr>]) -> Command {
    let mut command = command(root);
    command
        .arg(LITERAL)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// Output of a read, refusing anything longer than `limit`.
pub(crate) fn read_bounded(
    root: &Path,
    args: &[impl AsRef<OsStr>],
    limit: usize,
    accept: &[i32],
) -> Result<Option<Vec<u8>>, Error> {
    let mut child = reader(root, args).spawn().map_err(unavailable)?;
    let errors = drain(child.stderr.take());
    let mut bytes = Vec::new();
    let result = child
        .stdout
        .take()
        .ok_or(Error::Status)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes);
    if result.is_err() || bytes.len() > limit {
        let _ = child.kill();
        let _ = child.wait();
        return if result.is_err() {
            Err(Error::Status)
        } else {
            Ok(None)
        };
    }
    let status = child.wait().map_err(|_| Error::Status)?;
    if status.code().is_some_and(|code| accept.contains(&code)) {
        Ok(Some(bytes))
    } else {
        Err(Error::Command(message(&errors.join().unwrap_or_default())))
    }
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = (&mut pipe).take(TAIL as u64).read_to_end(&mut kept);
            let _ = std::io::copy(&mut pipe, &mut std::io::sink());
        }
        kept
    })
}

/// A complete read, or a failure. Nothing partial is returned.
pub(crate) fn read(root: &Path, args: &[impl AsRef<OsStr>]) -> Result<Vec<u8>, Error> {
    read_bounded(root, args, READ_LIMIT, &[0])?.ok_or(Error::Status)
}

/// Hash output of any length without keeping it.
pub(crate) fn fingerprint(root: &Path, args: &[impl AsRef<OsStr>]) -> Result<u64, Error> {
    fingerprint_index(root, args, None)
}

pub(crate) fn fingerprint_index(
    root: &Path,
    args: &[impl AsRef<OsStr>],
    index: Option<&Path>,
) -> Result<u64, Error> {
    let mut command = reader(root, args);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let mut child = command.stderr(Stdio::null()).spawn().map_err(unavailable)?;
    let mut pipe = child.stdout.take().ok_or(Error::Status)?;
    let mut hash = crate::diff::Fnv::default();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hash.add(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Status);
            }
        }
    }
    if child.wait().map_err(|_| Error::Status)?.success() {
        Ok(hash.finish())
    } else {
        Err(Error::Status)
    }
}

pub(crate) fn lines(root: &Path, args: &[impl AsRef<OsStr>]) -> Result<Vec<String>, Error> {
    Ok(String::from_utf8_lossy(&read(root, args)?)
        .lines()
        .map(str::to_owned)
        .collect())
}

pub(crate) fn one(root: &Path, args: &[impl AsRef<OsStr>]) -> Result<String, Error> {
    let mut lines = lines(root, args)?;
    if lines.len() == 1 {
        lines.pop().ok_or(Error::Status)
    } else {
        Err(Error::Status)
    }
}

/// Fields separated by NUL, without a final empty field.
pub(crate) fn fields(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .strip_suffix(b"\0")
        .into_iter()
        .flat_map(|bytes| bytes.split(|&byte| byte == 0))
}

/// Run a short write that never needs the network, a prompt or cancellation.
pub(crate) fn write(
    root: &Path,
    args: &[impl AsRef<OsStr>],
    input: &[u8],
    index: Option<&Path>,
) -> Result<Vec<u8>, Error> {
    let mut command = command(root);
    command.arg(LITERAL).args(args);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    finish(&mut command, input)
}

pub(crate) fn finish(command: &mut Command, input: &[u8]) -> Result<Vec<u8>, Error> {
    unattended(command, None);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(unavailable)?;
    let errors = drain(child.stderr.take());
    let feeding = feed(&mut child, input);
    let mut output = Vec::new();
    let read = child
        .stdout
        .take()
        .ok_or(Error::Status)?
        .read_to_end(&mut output);
    let status = child.wait().map_err(|_| Error::Status)?;
    let _ = feeding.join();
    let errors = errors.join().unwrap_or_default();
    if status.success() && read.is_ok() {
        return Ok(output);
    }
    let text = message(&errors);
    Err(Error::Command(if text.is_empty() {
        message(&output)
    } else {
        text
    }))
}

fn feed(child: &mut Child, input: &[u8]) -> std::thread::JoinHandle<()> {
    let pipe = child.stdin.take();
    let input = input.to_vec();
    std::thread::spawn(move || {
        if let Some(mut pipe) = pipe {
            // Git reports unread input itself through its exit status.
            let _ = pipe.write_all(&input);
        }
    })
}

/// Never wait on a terminal nobody is watching.
fn unattended(command: &mut Command, askpass: Option<&Path>) {
    if askpass.is_some() {
        command.env(ASKPASS, "1");
    }
    let program = askpass.unwrap_or(Path::new("/bin/false"));
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", program)
        .env("SSH_ASKPASS", program)
        .env("SSH_ASKPASS_REQUIRE", "force");
}

/// One step of an operation.
pub(crate) struct Run<'a> {
    pub index: Option<&'a Path>,
    pub args: &'a [OsString],
    pub input: Option<&'a [u8]>,
    /// Whether stopping half way leaves nothing behind in the worktree.
    pub cancellable: bool,
}

/// Keeps Ctrl+C and Ctrl+Z from reaching Git in a shared terminal while it
/// changes files. Keys pressed meanwhile are dropped.
struct Uninterrupted(Termios);

impl Uninterrupted {
    fn start() -> Option<Self> {
        let before = tcgetattr(std::io::stdin()).ok()?;
        let mut shielded = before.clone();
        shielded.local_modes.remove(LocalModes::ISIG);
        tcsetattr(std::io::stdin(), OptionalActions::Now, &shielded).ok()?;
        Some(Self(before))
    }
}

impl Drop for Uninterrupted {
    fn drop(&mut self) {
        let _ = tcsetattr(std::io::stdin(), OptionalActions::Flush, &self.0);
    }
}

/// Run Git for an operation, passing its output on while it works.
pub(crate) fn run(root: &Path, step: &Run<'_>, execution: &mut Execution<'_>) -> Result<(), Error> {
    let mut command = command(root);
    if let Some(index) = step.index {
        command.env("GIT_INDEX_FILE", index);
    }
    command
        .args(step.args)
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_MERGE_AUTOEDIT", "no")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let terminal = execution.prompts == Prompts::Terminal;
    match &execution.prompts {
        Prompts::Terminal => {
            command.stdin(Stdio::inherit());
        }
        other => {
            let askpass = match other {
                Prompts::Askpass(program) => Some(program.as_path()),
                _ => None,
            };
            unattended(&mut command, askpass);
            // Its helpers stop together with Git.
            command.stdin(Stdio::null()).process_group(0);
        }
    }
    if step.input.is_some() {
        command.stdin(Stdio::piped());
    }
    let _shield = (terminal && !step.cancellable).then(Uninterrupted::start);
    let mut child = command.spawn().map_err(unavailable)?;
    if let Some(input) = step.input {
        drop(feed(&mut child, input));
    }
    let (sender, receiver) = mpsc::channel::<Vec<u8>>();
    forward(child.stdout.take(), sender.clone());
    forward(child.stderr.take(), sender);

    let mut tail = Vec::new();
    let mut stop: Option<Instant> = None;
    let mut exited: Option<(std::process::ExitStatus, Instant)> = None;
    loop {
        if exited.is_some() && stop.is_some() {
            break;
        }
        match receiver.recv_timeout(POLL) {
            Ok(chunk) => {
                (execution.output)(&chunk);
                tail.extend_from_slice(&chunk);
                if tail.len() > 2 * TAIL {
                    tail.drain(..tail.len() - TAIL);
                }
            }
            Err(RecvTimeoutError::Disconnected) if exited.is_some() => break,
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(POLL),
            // A credential daemon can hold the pipe open long after Git ended.
            Err(RecvTimeoutError::Timeout)
                if exited.is_some_and(|(_, at)| at.elapsed() > 10 * POLL) =>
            {
                break;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if exited.is_none() {
            exited = child
                .try_wait()
                .map_err(|_| Error::Status)?
                .map(|status| (status, Instant::now()));
        }
        if exited.is_some() || !step.cancellable {
            continue;
        }
        match stop {
            None if (execution.cancelled)() => {
                signal(&child, terminal, Signal::TERM);
                stop = Some(Instant::now());
            }
            Some(at) if at.elapsed() > GRACE => signal(&child, terminal, Signal::KILL),
            _ => {}
        }
    }
    // Git can exit on TERM while a hook still owns the group's pipes.
    // Only a nonterminal child has a process group of its own.
    if let Some(at) = stop
        && !terminal
        && let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw)
    {
        loop {
            let escalate = at.elapsed() >= GRACE;
            let result = if escalate {
                kill_process_group(pid, Signal::KILL)
            } else {
                rustix::process::test_kill_process_group(pid)
            };
            match result {
                Err(rustix::io::Errno::SRCH) => break,
                Err(_) => {
                    return Err(Error::Command(
                        "Git stopped, but its helpers may still be running.".into(),
                    ));
                }
                Ok(()) if escalate => break,
                Ok(()) => std::thread::sleep(POLL),
            }
        }
    }
    match exited {
        // It finished before the request to stop reached it.
        Some((status, _)) if status.success() => Ok(()),
        // A terminal interrupts Git directly, maybe before it was asked here.
        Some(_) if stop.is_some() || (step.cancellable && (execution.cancelled)()) => {
            Err(Error::Cancelled)
        }
        _ => Err(Error::Command(message(&tail))),
    }
}

fn signal(child: &Child, terminal: bool, signal: Signal) {
    let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) else {
        return;
    };
    // In a terminal Git shares the caller's group, so only Git is addressed.
    let _ = if terminal {
        kill_process(pid, signal)
    } else {
        kill_process_group(pid, signal)
    };
}

fn forward(pipe: Option<impl Read + Send + 'static>, sender: mpsc::Sender<Vec<u8>>) {
    std::thread::spawn(move || {
        let Some(mut pipe) = pipe else { return };
        let mut buffer = [0; 8192];
        while let Ok(n) = pipe.read(&mut buffer) {
            if n == 0 || sender.send(buffer[..n].to_vec()).is_err() {
                break;
            }
        }
    });
}

fn unavailable(error: std::io::Error) -> Error {
    Error::Command(format!("Git could not be started: {error}"))
}

/// The useful end of Git's output: no progress, hints, controls or passwords.
pub(crate) fn message(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    let lines: Vec<String> = text
        .split('\n')
        // Progress rewrites one line; only its last state was left visible.
        .map(|line| {
            line.trim_end_matches('\r')
                .rsplit('\r')
                .next()
                .unwrap_or_default()
        })
        .map(|line| line.trim_end())
        .filter(|line| !line.is_empty() && !line.starts_with("hint:"))
        .map(|line| redact(&line.chars().filter(|c| !c.is_control()).collect::<String>()))
        .collect();
    lines[lines.len().saturating_sub(12)..].join("\n")
}

/// Hide credentials written into a URL.
pub(crate) fn redact(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at + 3);
        out.push_str(before);
        let end = after
            .find(|c: char| c == '/' || c.is_whitespace() || c == '\'' || c == '"')
            .unwrap_or(after.len());
        rest = after;
        if let Some(user) = after[..end].rfind('@') {
            out.push_str("…@");
            rest = &after[user + 1..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_hide_credentials_progress_and_controls() {
        let raw = b"Receiving: 1%\rReceiving: 9%\rdone\nhint: try\nfatal: \x1b[31mno 'https://me:pa@ss@host/x@y'\n";
        assert_eq!(message(raw), "done\nfatal: [31mno 'https://…@host/x@y'");
        assert_eq!(redact("git@host:a/b"), "git@host:a/b");
    }
}
