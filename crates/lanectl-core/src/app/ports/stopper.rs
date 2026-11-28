//! The port that asks one process to stop.
//!
//! ```text
//!   stop(process, kind) ──> StopOutcome   Asked | NotThere | Replaced | Denied
//!                       └─> StopError     the process could not be told from another one
//! ```
//!
//! # Invariants
//!
//! - The process is named by its id and its start time ([`ProcessIdentity`]).
//!   Right before it is asked, the adapter reads the start time again: a
//!   different one is [`StopOutcome::Replaced`], and the process that was meant
//!   is not asked, whatever now has its id.
//! - One process is asked, never a group of them, and never a process that must
//!   not be a target (the process table's root, the init process, lanectl
//!   itself): that is [`StopOutcome::Denied`].
//! - Which signal a [`StopKind`] is, is the adapter's. The use case never
//!   chooses one.
//! - The answer is about what was done now: [`StopOutcome::Asked`] says that a
//!   request was sent, not that the process has ended.
//! - The method is `async` and does not block the polling thread; an adapter
//!   that has to read the process table moves that to a thread meant for it.
//!   Dropping the future before it resolves may or may not have sent the
//!   request: the use case does not drop it.
//!
//! # Errors
//!
//! [`StopError::Unreadable`]: the start time of the process could not be read,
//! so nothing was sent, because it could not be known to be the process that
//! was meant. The guard asks again at its next round, as it does for a stop
//! it has not recorded. [`StopError::Signal`]: the system refused the request
//! for a reason other than not being allowed, and nothing is known to have
//! been sent; the guard asks again at its next round.

use std::future::Future;

use thiserror::Error;

use super::SourceError;
use crate::domain::guard::{StopKind, StopOutcome};
use crate::domain::owner::ProcessIdentity;

/// Why a process could not be asked, and no outcome is known.
#[derive(Debug, Error)]
pub enum StopError {
    /// The start time of the process could not be read, so it could not be
    /// told from another process with its id.
    #[error("the process could not be read, so it was not asked to stop")]
    Unreadable(#[source] SourceError),
    /// The system refused the request.
    #[error("the request to stop the process could not be sent")]
    Signal(#[source] SourceError),
}

/// Asks processes to stop.
pub trait ProcessStopper: Send + Sync {
    /// Asks `process` to stop in the way `kind` says.
    fn stop(
        &self,
        process: ProcessIdentity,
        kind: StopKind,
    ) -> impl Future<Output = Result<StopOutcome, StopError>> + Send;
}
