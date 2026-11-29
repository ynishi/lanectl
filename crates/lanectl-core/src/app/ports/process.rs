//! The process-table port: which processes exist, since when, and what they
//! are.
//!
//! ```text
//!   current()          ──> this process                 ProcessIdentity | IdentifyError
//!   identify(pid)      ──> the process with that id     ProcessIdentity | IdentifyError
//!   observe(identities)──> one OwnerObservation each    (never fails)
//!   list()             ──> every process of the table   Vec<ProcessSeen> | ListError
//!   usage()            ──> the same, with each one's    Vec<ProcessUsage> | ListError
//!                          resident memory
//!   locate(identities, workspaces)
//!                      ──> where each one was found     one Whereabouts each (never fails)
//! ```
//!
//! # Invariants
//!
//! - A process is told apart from a later one that reuses its id by its start
//!   time, which [`ProcessIdentity`] carries.
//! - [`ProcessTable::observe`] does not fail. A process that cannot be read is
//!   reported as [`OwnerObservation::Unreadable`] for that process, which the
//!   domain treats as "not known to be dead"; a table that cannot be read at
//!   all reports every process that way, and the adapter says why once, in a
//!   warning. A command therefore still runs on a platform whose process table
//!   is closed to it.
//! - [`ProcessTable::list`] is the one method that fails when the table cannot
//!   be read, because a listing with nothing in it would say that no build
//!   runs. A process whose command cannot be read is in the listing with
//!   [`Command::Unreadable`](crate::domain::guard::Command::Unreadable); it is
//!   not left out. The program in a command is a name, never a path.
//! - [`ProcessTable::usage`] reads the table the way `list` does (the same
//!   processes, commands, owners and start times) and adds the resident memory
//!   of each, which `list` does not read. A process whose memory the table
//!   would not say is [`Resident::Unreadable`](crate::domain::guard::Resident::Unreadable),
//!   never a size of zero. It fails when the table cannot be read, and when a
//!   read of its own kind that the caller gave up on is still running: the
//!   adapter starts no second one, so a stuck read costs one thread and a
//!   failed read per round.
//! - [`ProcessTable::locate`] does not fail either, and it reads a working
//!   directory once: what it answers is a [`Whereabouts`], from which the
//!   judging's [`Location`](crate::domain::guard::Location) is derived by
//!   [`Whereabouts::location`] and nowhere else. A process that has gone, or
//!   that another process has replaced, is [`NoPlace::Gone`]; one whose working
//!   directory cannot be read is [`NoPlace::CwdUnreadable`]; one whose
//!   directory was read but could not be made a path is [`NoPlace::NotResolved`].
//!   Otherwise the answer is the resolved directory with the innermost of the
//!   given workspaces that contains it (compared the way the workspaces were
//!   made, canonical paths), or with none when it is in none of them.
//! - All the methods are `async` and do not block the polling thread: an
//!   adapter wraps its one blocking read of the process list in a thread meant
//!   for blocking work, and reads the table afresh on each call instead of
//!   keeping one open.
//! - Dropping a returned future loses nothing; the next call reads again.
//!
//! # Errors
//!
//! [`IdentifyError::NotFound`] means no process has that id now.
//! [`IdentifyError::Unreadable`] means the table could not answer, so nothing
//! is known about the process. [`ListError::Unreadable`] means the whole table
//! could not be read: the guard then changes nothing for that round.

use std::collections::HashMap;
use std::future::Future;

use thiserror::Error;

use super::SourceError;
use crate::domain::guard::{ProcessSeen, ProcessUsage, Whereabouts};
use crate::domain::ids::WorkspaceKey;
use crate::domain::owner::{OwnerObservation, ProcessIdentity};

/// Why a process could not be identified.
#[derive(Debug, Error)]
pub enum IdentifyError {
    /// No process has that id. For a child that was just started, it has
    /// already ended.
    #[error("no such process")]
    NotFound,
    /// The process table could not answer, or not for this process.
    #[error("the process could not be read")]
    Unreadable(#[source] SourceError),
}

/// Why the process table could not be listed.
#[derive(Debug, Error)]
pub enum ListError {
    /// The platform has no process table the adapter supports, or reading it
    /// failed.
    #[error("the process table could not be read")]
    Unreadable(#[source] SourceError),
}

/// Reads processes from the operating system.
pub trait ProcessTable: Send + Sync {
    /// The process lanectl itself runs as.
    fn current(&self) -> impl Future<Output = Result<ProcessIdentity, IdentifyError>> + Send;

    /// The process with this id, with the time it started.
    fn identify(
        &self,
        pid: u32,
    ) -> impl Future<Output = Result<ProcessIdentity, IdentifyError>> + Send;

    /// What looking at each of `identities` finds, one entry per identity.
    fn observe(
        &self,
        identities: &[ProcessIdentity],
    ) -> impl Future<Output = HashMap<ProcessIdentity, OwnerObservation>> + Send;

    /// Every process of the table, read afresh: its identity, its parent, its
    /// command and whose it is.
    fn list(&self) -> impl Future<Output = Result<Vec<ProcessSeen>, ListError>> + Send;

    /// Every process of the table, read afresh like [`ProcessTable::list`]
    /// and with how much memory each one holds in RAM. The health check asks
    /// it once in a round that watches a group of processes.
    ///
    /// # Errors
    ///
    /// [`ListError::Unreadable`] when the table cannot be read, or when the
    /// previous read of this kind has not returned yet (so a read that is
    /// stuck is not stacked on another).
    fn usage(&self) -> impl Future<Output = Result<Vec<ProcessUsage>, ListError>> + Send;

    /// Where each of `processes` was found: its working directory, resolved,
    /// and the innermost of `workspaces` that contains it, or the reason it
    /// could not be told. One entry per process asked about.
    fn locate(
        &self,
        processes: &[ProcessIdentity],
        workspaces: &[WorkspaceKey],
    ) -> impl Future<Output = HashMap<ProcessIdentity, Whereabouts>> + Send;
}
