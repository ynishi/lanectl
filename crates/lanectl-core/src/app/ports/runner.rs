//! The runner port: starting a command and watching the child it becomes.
//!
//! ```text
//!   Runner::spawn(command, workspace, env) ──> RunningChild
//!       child.pid()          the id to look up in the process table
//!       child.wait()         resolves with ChildExit (same answer every call)
//!       child.signal(sig)    send a signal to the child's process group
//!       child.kill()         send SIGKILL to the child's process group
//! ```
//!
//! # Invariants
//!
//! - The child runs in a process group of its own, so a signal sent to the
//!   child reaches the processes it started and a terminal's Ctrl-C does not
//!   reach it directly.
//! - [`RunningChild::wait`] is cancel safe and repeatable: dropping the future
//!   loses nothing, and calling it again, before or after the child ended,
//!   returns the same result. A use case races it against signals and timers.
//! - [`RunningChild::signal`] and [`RunningChild::kill`] only send; they do not
//!   wait for the child to react, and they do not block.
//! - The environment passed to [`Runner::spawn`] is what a recipe adds to the
//!   environment lanectl itself has.
//!
//! # Errors
//!
//! [`RunnerError::NotFound`], [`RunnerError::NotExecutable`],
//! [`RunnerError::DirectoryGone`] and [`RunnerError::Spawn`] mean the child was
//! never started; the use case records that as a failed start and keeps the
//! error as the cause.
//! [`RunnerError::Wait`] means the child's end could not be learned, and
//! [`RunnerError::Signal`] that a signal could not be sent.

use std::collections::BTreeMap;
use std::future::Future;

use thiserror::Error;

use super::{SourceError, WorkspaceLocation};
use crate::domain::ids::EnvName;
use crate::domain::job::{ChildExit, CommandLine, Signal, SpawnFailure};

/// Why starting, watching or signalling a child failed.
#[derive(Debug, Error)]
pub enum RunnerError {
    /// The program was not found.
    #[error("the program was not found")]
    NotFound(#[source] SourceError),
    /// The program was found but cannot be executed.
    #[error("the program cannot be executed")]
    NotExecutable(#[source] SourceError),
    /// The directory the child was to start in is not there (or is not a
    /// directory). Only a port that looks at the directory before it starts
    /// the child says this, as the clean tools port does; the runner of `run`
    /// reports the same case as [`NotFound`](Self::NotFound), as the system
    /// does.
    #[error("the directory the child was to start in is gone")]
    DirectoryGone(#[source] SourceError),
    /// The child could not be started for another reason.
    #[error("the child could not be started")]
    Spawn(#[source] SourceError),
    /// How the child ended could not be learned.
    #[error("waiting for the child failed")]
    Wait(#[source] SourceError),
    /// A signal could not be sent to the child.
    #[error("sending a signal to the child failed")]
    Signal(#[source] SourceError),
}

impl RunnerError {
    /// How a failed start is recorded. A variant that is not about starting
    /// (`Wait`, `Signal`) is recorded as `Other`, so the mapping from a spawn
    /// result to a record has no case that cannot happen; so is a directory
    /// that is gone, which is no fault of the program (a tool tells it apart,
    /// see [`CleanTools`](super::CleanTools)).
    pub fn spawn_failure(&self) -> SpawnFailure {
        match self {
            Self::NotFound(_) => SpawnFailure::NotFound,
            Self::NotExecutable(_) => SpawnFailure::NotExecutable,
            Self::DirectoryGone(_) | Self::Spawn(_) | Self::Wait(_) | Self::Signal(_) => {
                SpawnFailure::Other
            }
        }
    }
}

/// Starts commands.
pub trait Runner: Send + Sync {
    /// The child this runner starts.
    type Child: RunningChild;

    /// Starts `command` in `workspace` with `env` added to the environment, as
    /// the leader of a new process group.
    fn spawn(
        &self,
        command: &CommandLine,
        workspace: &WorkspaceLocation,
        env: &BTreeMap<EnvName, String>,
    ) -> impl Future<Output = Result<Self::Child, RunnerError>> + Send;
}

/// A child process lanectl started.
pub trait RunningChild: Send + Sync {
    /// The child's process id, which is also its process group's id.
    fn pid(&self) -> u32;

    /// Resolves when the child has ended, with how it ended.
    fn wait(&self) -> impl Future<Output = Result<ChildExit, RunnerError>> + Send;

    /// Sends `signal` to the child's process group.
    ///
    /// # Errors
    ///
    /// [`RunnerError::Signal`] when the signal could not be sent.
    fn signal(&self, signal: Signal) -> Result<(), RunnerError>;

    /// Sends SIGKILL to the child's process group.
    ///
    /// # Errors
    ///
    /// [`RunnerError::Signal`] when the signal could not be sent.
    fn kill(&self) -> Result<(), RunnerError>;
}
