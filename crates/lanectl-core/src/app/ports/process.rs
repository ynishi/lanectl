//! The process-table port: which processes exist, and since when.
//!
//! ```text
//!   current()          ──> this process                 ProcessIdentity | IdentifyError
//!   identify(pid)      ──> the process with that id     ProcessIdentity | IdentifyError
//!   observe(identities)──> one OwnerObservation each    (never fails)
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
//! - All three methods are `async` and do not block the polling thread: an
//!   adapter wraps its one blocking read of the process list in a thread meant
//!   for blocking work, and reads the table afresh on each call instead of
//!   keeping one open.
//! - Dropping a returned future loses nothing; the next call reads again.
//!
//! # Errors
//!
//! [`IdentifyError::NotFound`] means no process has that id now.
//! [`IdentifyError::Unreadable`] means the table could not answer, so nothing
//! is known about the process.

use std::collections::HashMap;
use std::future::Future;

use thiserror::Error;

use super::SourceError;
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
}
