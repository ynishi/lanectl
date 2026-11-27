//! Ports for the stages that come after the first, as traits only.
//!
//! A trait here fixes the boundary a later stage will use, so the use cases of
//! that stage and its adapters are written against a name that already exists.
//! No adapter is provided and no value implements these traits in this crate:
//! nothing can be constructed from here, so no public call can reach an
//! unfinished body.
//!
//! ```text
//!   stage   port             used by
//!   2       HeavyProcesses   the guard: heavy processes outside any leased workspace
//!   2       Probe            the health check: resource readings
//!   3       Cleaner          cleanup of a workspace's artifacts
//!   later   HarnessEvents    sessions and workspaces a harness reports
//!   later   Notifier         a notice that a lease was held past its limit
//!   later   RemoteLane       a lane that runs work off the machine
//! ```
//!
//! # Invariants
//!
//! - Each trait names what its stage needs and no more. The methods are the
//!   smallest that state the need, and the shape of each is free to change when
//!   its stage is built: the stage that uses a port is the one that knows what
//!   it requires of it.
//! - The same rules as every port apply to a method added later: an `async`
//!   method returns a `Send` future and does not block the polling thread, and
//!   dropping the future loses nothing the caller still needs.

use std::future::Future;

use super::SourceError;
use crate::domain::ids::{LaneName, OwnerName, WorkspaceKey};
use crate::domain::job::{ChildExit, CommandLine};
use crate::domain::owner::ProcessIdentity;

/// Finds heavy processes (compilers, test runners, servers) on the machine.
/// Used by the guard of the second stage.
pub trait HeavyProcesses: Send + Sync {
    /// The heavy processes running now.
    fn heavy(&self) -> impl Future<Output = Result<Vec<ProcessIdentity>, SourceError>> + Send;
}

/// Reads how loaded the machine is. Used by the health check of the second
/// stage.
pub trait Probe: Send + Sync {
    /// The free disk space, in bytes, where lanectl keeps its data.
    fn free_disk_bytes(&self) -> impl Future<Output = Result<u64, SourceError>> + Send;
}

/// Removes the artifacts of a workspace nobody claims. Used by the cleanup of
/// the third stage.
pub trait Cleaner: Send + Sync {
    /// Removes the artifacts of `workspace`, leaving the workspace itself.
    fn clean(
        &self,
        workspace: &WorkspaceKey,
    ) -> impl Future<Output = Result<(), SourceError>> + Send;
}

/// Receives what a coding-agent harness reports about its sessions.
pub trait HarnessEvents: Send + Sync {
    /// Resolves with the name of the next session that ended.
    fn next_session_end(&self) -> impl Future<Output = Option<OwnerName>> + Send;
}

/// Tells a person or an agent something.
pub trait Notifier: Send + Sync {
    /// Delivers `message`.
    fn notify(&self, message: &str) -> impl Future<Output = Result<(), SourceError>> + Send;
}

/// A lane that runs work somewhere other than this machine.
pub trait RemoteLane: Send + Sync {
    /// Runs `command` on `lane` and resolves when it ended.
    fn run(
        &self,
        lane: &LaneName,
        command: &CommandLine,
    ) -> impl Future<Output = Result<ChildExit, SourceError>> + Send;
}
