//! The clean tools port on this machine: the program a user named, started as
//! a child of this process in a process group of its own (rules R-U5, R-U7 and
//! R-U13 of the cleanup).
//!
//! ```text
//!   start(command, workspace, place)
//!       the directory <workspace>/<place> must be there and be a directory, looked at first
//!            not there, or not a directory           ──> DirectoryGone
//!            could not be looked at (permissions ..) ──> Spawn
//!       Command::new(program).args(..).current_dir(<workspace>/<place>).process_group(0)
//!            the environment is this process's own (for the daemon: what the service was
//!            installed with), the standard streams are this process's
//!       ── io error ──> NotFound (ENOENT) | NotExecutable (EACCES, ENOEXEC) | Spawn (other)
//!       ── ok ──────> ToolChild { the child of LocalRunner }
//!
//!   ToolChild   wait / signal / kill as the child of `run`
//!               dropped while the child has not been waited for: SIGKILL to its process group, once
//! ```
//!
//! # Invariants
//!
//! - The tool starts in `<workspace>/<place>` (the workspace for the empty
//!   place), leads a process group of its own, and is given exactly the
//!   program and arguments the use case made. Nothing is added to its
//!   arguments or its environment, and nothing is read from it: lanectl does
//!   not look at what the tool prints or removes.
//! - A tool resolves what it runs itself with the environment of the process
//!   that started it. For the daemon that is the `PATH` the service was
//!   installed with, which is not the one of a shell; the program lanectl starts
//!   is a path and does not depend on it.
//! - The child is started the way the child of `run` is
//!   ([`LocalRunner`]); this module adds only
//!   the look at the directory first and the handle's `Drop`.
//! - **A dropped handle kills its group.** The main path is the use case's: it
//!   asks the tool's group to end when the budget is over or the cleaning is
//!   cancelled, and kills it after `timing.signal_grace`. A use case that is
//!   dropped before it can (the daemon gives up a cleaning that does not close
//!   within the grace period) would leave the tool running with nobody
//!   watching it and its workspace no longer held. A request to end is not
//!   enough then: a tool that ignores it goes on removing with no hold on the
//!   workspace, so the handle sends SIGKILL to the process group when it is
//!   dropped while the end of the child has not been learned. It is one system
//!   call and it does not wait, so the group is gone a moment after the drop
//!   returns and not necessarily at that moment (the remaining limit of the
//!   cleaning; a process that is stuck in the kernel ends when the kernel lets
//!   it). A handle whose child was waited for sends nothing, so the id of a
//!   group that has ended is never signalled.
//!
//! # Errors
//!
//! [`RunnerError::DirectoryGone`]: the directory of the place (or the
//! workspace) is not there, or is not a directory, when the tool was to start;
//! looked at by this module before it starts anything, so that a directory that
//! disappeared since the places were searched is not told as a program that was
//! not found. [`RunnerError::NotFound`]: the program does not exist at that
//! path (a directory that vanished between the look and the start is told this
//! way too: it cannot be told apart from there). [`RunnerError::NotExecutable`]:
//! it exists and cannot be run. [`RunnerError::Spawn`]: any other failure to
//! start, and a directory that could not be looked at.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::{fs, io};

use nix::sys::signal::Signal as OsSignal;
use thiserror::Error;

use super::cleaner_fs::FsCleaner;
use super::runner_local::{LocalChild, LocalRunner};
use super::workspace_fs::is_absent;
use crate::app::ports::{CleanTools, Runner, RunnerError, RunningChild, WorkspaceLocation};
use crate::domain::cleanup::PlaceDir;
use crate::domain::ids::WorkspaceKey;
use crate::domain::job::{ChildExit, CommandLine, Signal};

/// The child of a tool, which kills its process group once if it is dropped
/// while the child still runs.
#[derive(Debug)]
pub struct ToolChild {
    inner: LocalChild,
}

impl RunningChild for ToolChild {
    fn pid(&self) -> u32 {
        self.inner.pid()
    }

    fn wait(&self) -> impl Future<Output = Result<ChildExit, RunnerError>> + Send {
        self.inner.wait()
    }

    fn signal(&self, signal: Signal) -> Result<(), RunnerError> {
        self.inner.signal(signal)
    }

    fn kill(&self) -> Result<(), RunnerError> {
        self.inner.kill()
    }
}

impl Drop for ToolChild {
    fn drop(&mut self) {
        if self.inner.has_ended() {
            return;
        }
        // The last resort for a dropped use case; see the module doc. One
        // system call, nothing waited for, and a failure has nobody to tell.
        if let Err(error) = self.inner.send(OsSignal::SIGKILL) {
            tracing::warn!(?error, "a dropped cleaning tool could not be killed");
        }
    }
}

/// `<workspace>/<place>` as a directory to start a child in.
fn directory_of(workspace: &WorkspaceKey, place: &PlaceDir) -> PathBuf {
    let root = PathBuf::from(workspace.as_str());
    if place.is_root() {
        root
    } else {
        root.join(place.as_str())
    }
}

/// What is at the directory a tool was to start in, when it is not a
/// directory.
#[derive(Debug, Error)]
#[error("{path} is not a directory")]
struct NotADirectory {
    path: PathBuf,
}

/// What is at `dir`, followed through links. Blocks.
fn what_is_at(dir: &Path) -> io::Result<fs::Metadata> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in look_at)"
    fs::metadata(dir)
}

/// Looks at `dir` before a tool is started in it: it must be there and be a
/// directory. What cannot be looked at is not taken for gone.
async fn look_at(dir: &Path) -> Result<(), RunnerError> {
    let path = dir.to_path_buf();
    let looked = tokio::task::spawn_blocking(move || what_is_at(&path)).await;
    match looked {
        // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
        Ok(Ok(meta)) if meta.is_dir() => Ok(()),
        Ok(Ok(_)) => Err(RunnerError::DirectoryGone(Box::new(NotADirectory {
            path: dir.to_path_buf(),
        }))),
        Ok(Err(error)) if is_absent(&error) => Err(RunnerError::DirectoryGone(Box::new(error))),
        Ok(Err(error)) => Err(RunnerError::Spawn(Box::new(error))),
        Err(error) => Err(RunnerError::Spawn(Box::new(error))),
    }
}

impl CleanTools for FsCleaner {
    type Child = ToolChild;

    fn start(
        &self,
        command: &CommandLine,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
    ) -> impl Future<Output = Result<ToolChild, RunnerError>> + Send {
        let command = command.clone();
        let directory = directory_of(workspace, place);
        async move {
            look_at(&directory).await?;
            let location = WorkspaceLocation::new(directory);
            let no_env = BTreeMap::new();
            let inner = LocalRunner.spawn(&command, &location, &no_env).await?;
            Ok(ToolChild { inner })
        }
    }
}
