//! Git's own text for a directory, for a reader that expects Git's wording.
//!
//! [`inspect`](crate::inspect) and [`diff_file`](crate::diff_file) return typed
//! results for interfaces. These functions return what `git status` and
//! `git diff` print instead. They run as they would in a shell there: any
//! directory inside a worktree works, and the person's Git configuration and
//! environment apply. Nothing is written and no optional lock is taken.
//!
//! Each call blocks for at most [`Limits::timeout`]. It stops the Git process
//! when that passes or when `cancelled` returns true.
use crate::Comparison;
use std::{
    fmt,
    io::Read,
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

/// How often a waiting call checks for cancellation.
const CHECK: Duration = Duration::from_millis(10);
const MAX_ERROR_BYTES: usize = 16 * 1024;

/// Bounds for one report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Retained output. Git still runs to completion, so its result is known.
    pub max_bytes: usize,
    /// Longest time the call may take.
    pub timeout: Duration,
}

/// Text that Git printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// At most [`Limits::max_bytes`] of output, with invalid UTF-8 replaced.
    pub text: String,
    /// Whether more output was dropped.
    pub truncated: bool,
}

/// Why no report is available. A partial report is never returned.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReportError {
    /// Git could not be started or read.
    Unavailable,
    /// The time limit passed and Git was stopped.
    TimedOut,
    /// The caller cancelled and Git was stopped.
    Cancelled,
    /// Git reported a failure, with the first line of its message.
    Failed(String),
}

impl fmt::Display for ReportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "git unavailable",
            Self::TimedOut => "git command timed out",
            Self::Cancelled => "git command cancelled",
            Self::Failed(line) => line,
        })
    }
}

impl std::error::Error for ReportError {}

/// The short status with its branch line, as `git status --short --branch`.
pub fn status(
    directory: &Path,
    limits: Limits,
    cancelled: impl Fn() -> bool,
) -> Result<Report, ReportError> {
    run(
        git(directory, &["status", "--short", "--branch"]),
        limits,
        cancelled,
    )
}

/// A unified diff as `git diff` prints it, optionally limited to one pathspec
/// relative to `directory`. External diff and text conversion programs never run.
pub fn diff(
    directory: &Path,
    comparison: Comparison,
    pathspec: Option<&str>,
    limits: Limits,
    cancelled: impl Fn() -> bool,
) -> Result<Report, ReportError> {
    let mut args = vec!["diff", "--no-ext-diff", "--no-textconv"];
    if comparison == Comparison::Staged {
        args.push("--staged");
    }
    if let Some(pathspec) = pathspec {
        args.extend(["--", pathspec]);
    }
    run(git(directory, &args), limits, cancelled)
}

fn git(directory: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(directory)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(args);
    command
}

/// Stop the process on every early return. Waiting avoids leaving a zombie.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run(
    mut command: Command,
    limits: Limits,
    cancelled: impl Fn() -> bool,
) -> Result<Report, ReportError> {
    let deadline = Instant::now() + limits.timeout;
    let mut child = Running(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| ReportError::Unavailable)?,
    );
    let stdout = collect(child.0.stdout.take(), limits.max_bytes)?;
    let stderr = collect(child.0.stderr.take(), MAX_ERROR_BYTES)?;
    let (output, truncated) = receive(&stdout, deadline, &cancelled)?;
    let (message, _) = receive(&stderr, deadline, &cancelled)?;
    let status = loop {
        if let Some(status) = child.0.try_wait().map_err(|_| ReportError::Unavailable)? {
            break status;
        }
        check(deadline, &cancelled)?;
        std::thread::sleep(Duration::from_millis(1));
    };
    if !status.success() {
        let message = String::from_utf8_lossy(&message);
        let line = message.lines().next().unwrap_or("git command failed");
        return Err(ReportError::Failed(line.trim().to_owned()));
    }
    Ok(Report {
        text: String::from_utf8_lossy(&output).into_owned(),
        truncated,
    })
}

type Output = std::io::Result<(Vec<u8>, bool)>;

/// Keep a prefix and discard the rest, so a full pipe never blocks Git. The
/// thread ends with the pipe even if nobody receives its result.
fn collect(
    pipe: Option<impl Read + Send + 'static>,
    max_bytes: usize,
) -> Result<Receiver<Output>, ReportError> {
    let mut pipe = pipe.ok_or(ReportError::Unavailable)?;
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("git-report".into())
        .spawn(move || {
            let mut read = || {
                let mut kept = Vec::new();
                (&mut pipe).take(max_bytes as u64).read_to_end(&mut kept)?;
                let dropped = std::io::copy(&mut pipe, &mut std::io::sink())?;
                Ok((kept, dropped > 0))
            };
            let _ = sender.send(read());
        })
        .map_err(|_| ReportError::Unavailable)?;
    Ok(receiver)
}

fn receive(
    output: &Receiver<Output>,
    deadline: Instant,
    cancelled: &impl Fn() -> bool,
) -> Result<(Vec<u8>, bool), ReportError> {
    loop {
        check(deadline, cancelled)?;
        let wait = CHECK.min(deadline.saturating_duration_since(Instant::now()));
        match output.recv_timeout(wait) {
            Ok(result) => return result.map_err(|_| ReportError::Unavailable),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(ReportError::Unavailable),
        }
    }
}

fn check(deadline: Instant, cancelled: &impl Fn() -> bool) -> Result<(), ReportError> {
    if cancelled() {
        return Err(ReportError::Cancelled);
    }
    if Instant::now() >= deadline {
        return Err(ReportError::TimedOut);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    fn limits(max_bytes: usize, millis: u64) -> Limits {
        Limits {
            max_bytes,
            timeout: Duration::from_millis(millis),
        }
    }

    /// The process records its own ID, so the test can check that it is gone.
    fn is_running(file: &Path) -> bool {
        let id = std::fs::read_to_string(file).unwrap();
        Path::new("/proc").join(id.trim()).exists()
    }

    #[test]
    fn output_is_bounded_without_losing_the_result() {
        let run = |script, max| run(shell(script), limits(max, 5000), || false);
        let exact = run("printf abcd", 4).unwrap();
        assert_eq!((exact.text.as_str(), exact.truncated), ("abcd", false));
        let long = run("yes | head -c 300000", 5).unwrap();
        assert_eq!((long.text.as_str(), long.truncated), ("y\ny\ny", true));
        assert_eq!(
            run(
                "yes | head -c 300000; echo ' bad '>&2; echo more >&2; exit 3",
                5
            ),
            Err(ReportError::Failed("bad".into()))
        );
        assert_eq!(
            run("exit 1", 5),
            Err(ReportError::Failed("git command failed".into()))
        );
        assert_eq!(
            super::run(Command::new("/nonexistent/git"), limits(5, 100), || false),
            Err(ReportError::Unavailable)
        );
    }

    #[test]
    fn timeout_and_cancellation_stop_the_process() {
        let dir = tempfile::tempdir().unwrap();
        for cancel in [false, true] {
            let file = dir.path().join(format!("{cancel}"));
            let script = format!("echo $$ > '{}'; exec sleep 30", file.display());
            let start = Instant::now();
            // Cancel only after the process has identified itself.
            let ready = || std::fs::read_to_string(&file).is_ok_and(|s| s.ends_with('\n'));
            let result = run(shell(&script), limits(10, 700), || cancel && ready());
            let expected = if cancel {
                ReportError::Cancelled
            } else {
                ReportError::TimedOut
            };
            assert_eq!(result, Err(expected));
            assert!(start.elapsed() < Duration::from_secs(5));
            assert!(!is_running(&file));
        }
    }
}
