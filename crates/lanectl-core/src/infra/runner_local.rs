//! The runner port on this machine: `tokio::process` to start, `nix` to
//! signal.
//!
//! ```text
//!   spawn(command, workspace, env)
//!       Command::new(program).args(..).current_dir(workspace).envs(env).process_group(0)
//!       ── io error ──> NotFound (ENOENT) | NotExecutable (EACCES, ENOEXEC) | Spawn (other)
//!       ── ok ──────> LocalChild { pid, child behind a lock, the end once known }
//!
//!   wait()     the end already known? ── yes ──> the same answer
//!              └─ no ──> lock the child ──> Child::wait ──> ChildExit (kept for every later call)
//!   signal(s)  killpg(pid, signal_number(s))      kill()  killpg(pid, SIGKILL)
//! ```
//!
//! # Invariants
//!
//! - The child leads a process group of its own (`process_group(0)`), so its
//!   group id is its pid, and a signal sent to the group reaches what the
//!   child started.
//! - `wait` is cancel safe and repeatable: the lock and tokio's `Child::wait`
//!   are both cancel safe, and the first answer is kept and returned to every
//!   call after it, including the error of a wait that failed.
//! - `signal` and `kill` only send. A group that no longer exists (`ESRCH`)
//!   is not an error: there is nothing left to stop. After the leader has
//!   been reaped and its last group member has ended, the system may give the
//!   id to a new group; a signal sent after that reaches the new group, so the
//!   caller sends signals while the child runs.
//! - The child inherits lanectl's environment, with `env` added on top, and
//!   lanectl's standard input, output and error.
//!
//! # Errors
//!
//! - [`RunnerError::NotFound`]: the program is not on `PATH` or the path
//!   does not exist. A workspace directory that does not exist is reported the
//!   same way by the operating system.
//! - [`RunnerError::NotExecutable`]: the file exists but lacks the execute
//!   permission, or is not a format the system can run.
//! - [`RunnerError::Spawn`]: any other failure to start (too many processes,
//!   out of memory).
//! - [`RunnerError::Wait`]: the child's end could not be learned, or it
//!   ended in a way that has neither a code nor a signal.
//! - [`RunnerError::Signal`]: the signal could not be sent (a permission the
//!   group does not give, or a number the system does not know).

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::sync::{Arc, OnceLock};

use nix::errno::Errno;
use nix::sys::signal::{self as nix_signal, killpg};
use nix::unistd::Pid;
use thiserror::Error;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

use crate::app::ports::{Runner, RunnerError, RunningChild, WorkspaceLocation};
use crate::app::signal_number;
use crate::domain::ids::EnvName;
use crate::domain::job::{ChildExit, CommandLine, Signal, TerminationSignal};

/// Starts commands as children of this process.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalRunner;

/// A child [`LocalRunner`] started.
#[derive(Debug)]
pub struct LocalChild {
    pid: u32,
    child: Mutex<Child>,
    ended: OnceLock<Result<ChildExit, Arc<WaitFailure>>>,
}

/// Why the end of a child could not be learned. Kept so every call to `wait`
/// returns the same cause.
#[derive(Debug, Error)]
enum WaitFailure {
    #[error("waiting for the child failed")]
    Io(#[source] io::Error),
    #[error("the child ended with neither an exit code nor a signal")]
    NoCodeNorSignal,
    #[error("the child ended by signal {0}, which is not a valid signal number")]
    BadSignal(i32),
}

/// The kept failure, shared by every call that reports it.
#[derive(Debug, Error)]
#[error(transparent)]
struct SharedWaitFailure(Arc<WaitFailure>);

/// The child started but has no pid, which only an already reaped child has.
#[derive(Debug, Error)]
#[error("the child ended before its process id could be read")]
struct NoPid;

/// A process id or signal number out of range for the system call.
#[derive(Debug, Error)]
#[error("{what} {value} is out of range")]
struct OutOfRange {
    what: &'static str,
    value: i64,
}

fn spawn_error(error: io::Error) -> RunnerError {
    let not_executable = error.raw_os_error() == Some(Errno::ENOEXEC as i32);
    match error.kind() {
        io::ErrorKind::NotFound => RunnerError::NotFound(Box::new(error)),
        io::ErrorKind::PermissionDenied => RunnerError::NotExecutable(Box::new(error)),
        _ if not_executable => RunnerError::NotExecutable(Box::new(error)),
        _ => RunnerError::Spawn(Box::new(error)),
    }
}

fn command(
    line: &CommandLine,
    workspace: &WorkspaceLocation,
    env: &BTreeMap<EnvName, String>,
) -> Command {
    let mut command = Command::new(line.program());
    command
        .args(line.args())
        .current_dir(workspace.as_path())
        .envs(env.iter().map(|(name, value)| (name.as_str(), value)))
        .process_group(0)
        .kill_on_drop(false);
    command
}

impl Runner for LocalRunner {
    type Child = LocalChild;

    fn spawn(
        &self,
        command_line: &CommandLine,
        workspace: &WorkspaceLocation,
        env: &BTreeMap<EnvName, String>,
    ) -> impl Future<Output = Result<LocalChild, RunnerError>> + Send {
        let mut command = command(command_line, workspace, env);
        async move {
            let child = command.spawn().map_err(spawn_error)?;
            let pid = child
                .id()
                .ok_or_else(|| RunnerError::Spawn(Box::new(NoPid)))?;
            Ok(LocalChild {
                pid,
                child: Mutex::new(child),
                ended: OnceLock::new(),
            })
        }
    }
}

fn child_exit(status: io::Result<ExitStatus>) -> Result<ChildExit, Arc<WaitFailure>> {
    let status = status.map_err(|error| Arc::new(WaitFailure::Io(error)))?;
    if let Some(code) = status.code() {
        return Ok(ChildExit::Exited(code));
    }
    let Some(number) = status.signal() else {
        return Err(Arc::new(WaitFailure::NoCodeNorSignal));
    };
    match u8::try_from(number).map(TerminationSignal::new) {
        Ok(Ok(signal)) => Ok(ChildExit::Signaled(signal)),
        Ok(Err(_)) | Err(_) => Err(Arc::new(WaitFailure::BadSignal(number))),
    }
}

fn reported(ended: &Result<ChildExit, Arc<WaitFailure>>) -> Result<ChildExit, RunnerError> {
    match ended {
        Ok(exit) => Ok(*exit),
        Err(failure) => Err(RunnerError::Wait(Box::new(SharedWaitFailure(Arc::clone(
            failure,
        ))))),
    }
}

impl LocalChild {
    /// Whether a `wait` has learned how the child ended. Until then the child
    /// is, as far as this handle knows, still running (or ended and not yet
    /// reaped, which keeps its process group's id from being given away).
    pub(super) fn has_ended(&self) -> bool {
        self.ended.get().is_some()
    }

    /// Sends `signal` to the child's process group, as [`RunningChild::signal`]
    /// does, for a handle that wraps this one.
    pub(super) fn send(&self, signal: nix_signal::Signal) -> Result<(), RunnerError> {
        let group = i32::try_from(self.pid).map_err(|_| {
            RunnerError::Signal(Box::new(OutOfRange {
                what: "process id",
                value: i64::from(self.pid),
            }))
        })?;
        match killpg(Pid::from_raw(group), signal) {
            Ok(()) | Err(Errno::ESRCH) => Ok(()),
            Err(error) => Err(RunnerError::Signal(Box::new(error))),
        }
    }
}

impl RunningChild for LocalChild {
    fn pid(&self) -> u32 {
        self.pid
    }

    async fn wait(&self) -> Result<ChildExit, RunnerError> {
        if let Some(ended) = self.ended.get() {
            return reported(ended);
        }
        let mut child = self.child.lock().await;
        if let Some(ended) = self.ended.get() {
            return reported(ended);
        }
        let status = child.wait().await;
        reported(self.ended.get_or_init(|| child_exit(status)))
    }

    fn signal(&self, signal: Signal) -> Result<(), RunnerError> {
        let number = signal_number(signal);
        let os_signal = nix_signal::Signal::try_from(i32::from(number))
            .map_err(|error| RunnerError::Signal(Box::new(error)))?;
        self.send(os_signal)
    }

    fn kill(&self) -> Result<(), RunnerError> {
        self.send(nix_signal::Signal::SIGKILL)
    }
}

#[cfg(test)]
mod tests;
