//! The program files port: what an executable looks like, and which one this
//! process runs.
//!
//! ```text
//!   mark(shown)  ──> Mark::Read(how the file looks) | Mark::Missing | Mark::Unread
//!   here()       ──> ProgramSeen { shown: the running executable's path, mark: mark(shown) }
//! ```
//!
//! # Invariants
//!
//! - It only looks: nothing is written, and a file that is not there is
//!   [`Mark::Missing`], never an error and never [`Mark::Unread`]. A file that
//!   could not be looked at (a directory that cannot be entered, no permission)
//!   is [`Mark::Unread`]; the adapter says why in its log, because the mark
//!   cannot.
//! - How a mark is made is the adapter's. Two marks of one file are equal as
//!   long as the file is, and two marks of files that differ are not, as far as
//!   the adapter can tell; the use cases only compare them
//!   ([`ProgramMatch::of`](crate::domain::watch::ProgramMatch::of)).
//! - The methods are `async` and do not block the polling thread. Dropping a
//!   future loses nothing, since it only reads.
//!
//! # Errors
//!
//! [`ProgramError::Here`]: the process could not say which executable it runs.

use std::future::Future;

use thiserror::Error;

use super::SourceError;
use crate::domain::watch::{Mark, ProgramSeen};

/// Why the program this process runs is not known.
#[derive(Debug, Error)]
pub enum ProgramError {
    /// The path of the running executable could not be read.
    #[error("the path of the running program could not be read")]
    Here(#[source] SourceError),
}

/// Looks at executables.
pub trait ProgramFiles: Send + Sync {
    /// What the file at `shown` looks like now.
    fn mark(&self, shown: &str) -> impl Future<Output = Mark> + Send;

    /// The program this process runs: its path, and what the file looks like.
    ///
    /// # Errors
    ///
    /// [`ProgramError::Here`] when the process cannot say which file it runs.
    fn here(&self) -> impl Future<Output = Result<ProgramSeen, ProgramError>> + Send;
}
