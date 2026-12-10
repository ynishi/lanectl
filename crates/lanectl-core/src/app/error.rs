//! The ways a use case fails, one enum per use case.
//!
//! An error here is a failure of lanectl itself: the store, the workspace, the
//! recipes, a process the caller named. What happened to the work (it ran, it
//! was refused a slot, it was cancelled) is an `Ok` report, never an error, so
//! a caller cannot take a refused slot for a broken lanectl.
//!
//! # Errors
//!
//! - [`RunError::Store`] and [`AcquireError::Store`] come from a write that
//!   failed before any child was started: the first write, or a poll write
//!   that failed for a reason other than the store being busy (a busy poll is
//!   retried). Once a child is running, a store failure is a warning, not an
//!   error, because the child's result must not be hidden by the record.
//! - [`RunError::Daemon`] and [`AcquireError::Daemon`]: a command that is the
//!   daemon's client could not ask it for a slot, or the daemon failed to give
//!   one; nothing was started.
//! - [`RunError::Wait`] means the child's end could not be learned. The child
//!   has been sent SIGKILL, and its lease will expire when the process is gone.
//! - [`AcquireError::Identify`] means the process named by `--pid` is not there
//!   or could not be read; nothing was written, because a process the caller
//!   named and lanectl cannot check is refused.
//! - [`ReleaseError`], [`HeartbeatError`] and [`StatusError`] carry the store's
//!   failure. A store that holds no beat of the daemon fails `status` with
//!   [`StoreError::Corrupt`]. A program that cannot be named does not fail
//!   `status`: the report says that it is not known whether the file is the
//!   one the daemon started as.
//! - [`HistoryError`], [`LogError`], [`FreeSpaceError`], [`InboxError`] and
//!   [`WatchError`] carry the store's failure as well. [`HistoryError`] also says that the workspace asked for could not
//!   be read or is no valid key. A [`WatchError::Store`] is also what a lease
//!   whose job is not in the store is: [`StoreError::Corrupt`].
//! - [`DaemonError::OwnProcessUnreadable`] means the daemon could not read the
//!   process it runs as, and a daemon that cannot name itself cannot write its
//!   beat; nothing was written. [`DaemonError::Store`] comes from
//!   the write that records the start or the stop. A round that fails while
//!   the daemon runs is a warning, not an error: the daemon goes on and tries
//!   again at the next tick.
//! - [`GuardError`] and [`HealthError`] carry the store's failure of one round.
//!   A resource that cannot be read is no error of a health round: it is
//!   recorded as a state of its own.
//! - [`CleanError::Space`] means the claims or the keeps could not be read, so
//!   nothing was removed; [`CleanError::Store`] the store failing before the
//!   reclaim began. A place that could not be read, a removal that failed, a
//!   free space that could not be read and a record that could not be written
//!   are in the report or warnings, not errors.
//!   [`CleanError::Name`] is the domain refusing a name written into the code.
//! - [`WorktreeError::Store`] and [`WorktreeError::Name`] are the same two for
//!   the removal of worktrees; [`WorktreeError::UnknownProject`] is a project
//!   the request names that the settings do not have. A listing that failed,
//!   a git that refused, a process table that could not be listed and a store
//!   that could not be read for one worktree are in the report (the worktree
//!   is kept), not errors.
//! - [`KeepError::Path`] and [`UnkeepError::Path`] mean the path is not an
//!   absolute path of valid UTF-8; [`KeepError::Resolve`] and
//!   [`UnkeepError::Resolve`] mean the place could not be read (a place that
//!   does not exist is not that); [`KeepError::Over`] means the end of the keep
//!   is not later than now, and [`KeepError::NoIdle`] that its idle span is
//!   zero. Nothing was written for any of them. The store failing is
//!   [`KeepError::Store`] and [`UnkeepError::Store`].
//! - [`KeepRoundError`] carries the store's failure of one keep round of the
//!   daemon; nothing was removed, and the next round tries again.

use thiserror::Error;

use super::keep::KeepPathError;
use super::ports::{IdentifyError, LanesError, RunnerError, StoreError, WorkspaceError};
use super::space::SpaceError;
use crate::domain::ids::InvalidName;
use crate::domain::recipe::ResolveError;
use crate::domain::worktree::ProjectName;

/// Why `run` failed.
#[derive(Debug, Error)]
pub enum RunError {
    /// The workspace could not be located.
    #[error("the workspace could not be located")]
    Workspace(#[from] WorkspaceError),
    /// The recipes could not be resolved.
    #[error("the recipes could not be resolved")]
    Recipe(#[from] ResolveError),
    /// The store failed before the command started.
    #[error("the store failed before the command started")]
    Store(#[from] StoreError),
    /// The daemon could not be asked for a slot, or failed, before the command
    /// started.
    #[error("the daemon failed before the command started")]
    Daemon(#[from] LanesError),
    /// The end of the child could not be learned.
    #[error("the end of the child could not be learned")]
    Wait(#[source] RunnerError),
}

/// Why `acquire` failed.
#[derive(Debug, Error)]
pub enum AcquireError {
    /// The workspace could not be located.
    #[error("the workspace could not be located")]
    Workspace(#[from] WorkspaceError),
    /// The recipes could not be resolved.
    #[error("the recipes could not be resolved")]
    Recipe(#[from] ResolveError),
    /// The process named by `--pid` could not be identified.
    #[error("the process to hold the slot could not be identified")]
    Identify(#[from] IdentifyError),
    /// The store failed.
    #[error("the store failed")]
    Store(#[from] StoreError),
    /// The daemon could not be asked for a slot, or failed.
    #[error("the daemon failed")]
    Daemon(#[from] LanesError),
}

/// Why `release` failed.
#[derive(Debug, Error)]
pub enum ReleaseError {
    /// The store failed.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

/// Why `heartbeat` failed.
#[derive(Debug, Error)]
pub enum HeartbeatError {
    /// The store failed.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

/// Why `status` failed.
#[derive(Debug, Error)]
pub enum StatusError {
    /// The store failed.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

/// Why `history` failed.
#[derive(Debug, Error)]
pub enum HistoryError {
    /// The workspace to look for could not be read.
    #[error("the workspace could not be read")]
    Workspace(#[from] WorkspaceError),
    /// The workspace to look for is not a valid key.
    #[error("the workspace has no valid key")]
    Key(#[from] InvalidName),
    /// The workspace to look for is not valid UTF-8.
    #[error("the workspace is not valid UTF-8")]
    NotUtf8,
    /// The store failed.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

/// Why `log` failed.
#[derive(Debug, Error)]
pub enum LogError {
    /// The store failed.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

/// Why `disk`, the series of the free space, failed.
#[derive(Debug, Error)]
pub enum FreeSpaceError {
    /// The store failed.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

/// Why `inbox`, or counting the unread notes of an owner, failed.
#[derive(Debug, Error)]
pub enum InboxError {
    /// The store failed.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

/// Why `wait` failed.
#[derive(Debug, Error)]
pub enum WatchError {
    /// The store failed, or holds a lease whose job is not there.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

/// Why a round of the guard failed.
#[derive(Debug, Error)]
pub enum GuardError {
    /// The store failed. A listing of the process table that fails is not an
    /// error: the round judges nothing and says so in a warning.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

/// Why a round of the health check failed.
#[derive(Debug, Error)]
pub enum HealthError {
    /// The store failed. A resource that could not be read is not an error:
    /// the round leaves its state as it was and says so in a warning.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

/// Why `clean` failed.
#[derive(Debug, Error)]
pub enum CleanError {
    /// The store failed before the reclaim began.
    #[error("the store failed")]
    Store(#[from] StoreError),
    /// The name a reclaim holds the run of a claim under was refused by the
    /// domain.
    #[error("the name of the hold was refused")]
    Name(#[from] InvalidName),
    /// The claims or the keeps could not be read; nothing was removed.
    #[error(transparent)]
    Space(#[from] SpaceError),
}

/// Why `remove_worktrees` failed.
#[derive(Debug, Error)]
pub enum WorktreeError {
    /// The store failed before the run began. Nothing was held.
    #[error("the store failed")]
    Store(#[from] StoreError),
    /// The name a removal holds a worktree under was refused by the domain.
    #[error("the name of the hold was refused")]
    Name(#[from] InvalidName),
    /// The project the request names is not in the settings.
    #[error("no project named {0} in [worktrees.projects]")]
    UnknownProject(ProjectName),
}

/// Why `keep` failed.
#[derive(Debug, Error)]
pub enum KeepError {
    /// The path cannot be a keep. Nothing was written.
    #[error("the path cannot be kept")]
    Path(#[from] KeepPathError),
    /// The place could not be read, for a reason other than that it does not
    /// exist. Nothing was written.
    #[error("the place could not be read")]
    Resolve(#[source] WorkspaceError),
    /// The keep would end before it began (`until` is not later than now), so
    /// it would never count. Nothing was written.
    #[error("the keep would already be over: its end is not later than now")]
    Over,
    /// The idle span is zero, so the keep would lapse as soon as it was
    /// declared. Nothing was written.
    #[error("the keep would lapse at once: its idle span is zero")]
    NoIdle,
    /// The store failed.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

/// Why the keep round of the daemon failed.
#[derive(Debug, Error)]
pub enum KeepRoundError {
    /// The store failed: nothing was removed this round.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

/// Why `unkeep` failed.
#[derive(Debug, Error)]
pub enum UnkeepError {
    /// The path cannot be a keep. Nothing was written.
    #[error("the path cannot be kept")]
    Path(#[from] KeepPathError),
    /// The place could not be read, for a reason other than that it does not
    /// exist. Nothing was written.
    #[error("the place could not be read")]
    Resolve(#[source] WorkspaceError),
    /// The store failed.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

/// Why `daemon` failed.
#[derive(Debug, Error)]
pub enum DaemonError {
    /// The process the daemon runs as could not be read.
    #[error("the process the daemon runs as could not be read")]
    OwnProcessUnreadable,
    /// The name the daemon records itself under was refused by the domain.
    #[error("the daemon's name was refused")]
    Name(#[from] InvalidName),
    /// The store failed when the start or the stop was recorded.
    #[error("the store failed")]
    Store(#[from] StoreError),
}
