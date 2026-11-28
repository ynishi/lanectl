//! The clean tools port: starting the program a user named to remove build
//! output, and watching the child it becomes (rules R-U5, R-U7 and R-U13).
//!
//! ```text
//!   CleanTools::start(command, workspace, place) ──> a RunningChild
//!       the working directory is <workspace>/<place>, the environment is the process's own
//!       child.wait()        resolves with ChildExit (same answer every call)
//!       child.signal(sig)   asks the child's process group to end
//!       child.kill()        kills the child's process group
//! ```
//!
//! # Invariants
//!
//! - The child leads a process group of its own, so a signal sent to the child
//!   reaches what it started, and a terminal's Ctrl-C does not reach it
//!   directly.
//! - The use case that starts a tool does so only under the hold of the
//!   workspace, after the second look said the workspace may be cleaned, and
//!   never for a directory that holds a boundary. This port does not check
//!   either: it starts what it is given.
//! - The use case stops a tool as it stops the child of `run` and the command
//!   of a reaction (`stop_child`): it asks the group to end and kills it when
//!   `timing.signal_grace` has passed. That is the main path. A handle that is
//!   dropped while the child still runs KILLS its group: a cleaning that is
//!   dropped (the daemon gives one up) must not leave a tool running with no
//!   hold on the workspace, and a tool that ignores a request to end would
//!   do exactly that. The kill is one system call and waits for nothing, so the
//!   tool is gone a moment after, not necessarily when the drop returns.
//! - The directory the child is to start in is looked at before anything is
//!   started: one that is not there is [`RunnerError::DirectoryGone`], which is
//!   not the program that was not found.
//! - A tool takes no slot of a lane: it is not a job and not a build (see
//!   [`CleanMeans`](crate::domain::cleanup::CleanMeans)).
//! - What the tool removes is the tool's. This port promises only where the
//!   child starts.
//!
//! # Errors
//!
//! [`RunnerError::NotFound`], [`RunnerError::NotExecutable`],
//! [`RunnerError::DirectoryGone`] and [`RunnerError::Spawn`] mean the tool was
//! never started; the use case records that as a [`ToolEnd`], which
//! [`RunnerError::tool_end`] says: [`ToolEnd::DirectoryGone`] for the first
//! kind of the directory, [`ToolEnd::NotStarted`] for the others.

use std::future::Future;

use super::{RunnerError, RunningChild};
use crate::domain::cleanup::{PlaceDir, ToolEnd};
use crate::domain::ids::WorkspaceKey;
use crate::domain::job::CommandLine;

impl RunnerError {
    /// How a tool that could not be started is told in the report and the
    /// record: a directory that is gone is its own end, and every other
    /// failure to start is [`ToolEnd::NotStarted`] with how
    /// [`spawn_failure`](Self::spawn_failure) says.
    pub fn tool_end(&self) -> ToolEnd {
        match self {
            Self::DirectoryGone(_) => ToolEnd::DirectoryGone,
            Self::NotFound(_)
            | Self::NotExecutable(_)
            | Self::Spawn(_)
            | Self::Wait(_)
            | Self::Signal(_) => ToolEnd::NotStarted(self.spawn_failure()),
        }
    }
}

/// Starts the tools that remove build output.
pub trait CleanTools: Send + Sync {
    /// The child this port starts.
    type Child: RunningChild;

    /// Starts `command` in `<workspace>/<place>` (the workspace itself for the
    /// empty place) as the leader of a new process group, with the
    /// environment of this process.
    ///
    /// # Errors
    ///
    /// [`RunnerError::DirectoryGone`] when the directory is not there (looked
    /// at before the program is started), and the other start failures of
    /// [`Runner::spawn`](super::Runner::spawn).
    fn start(
        &self,
        command: &CommandLine,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
    ) -> impl Future<Output = Result<Self::Child, RunnerError>> + Send;
}
