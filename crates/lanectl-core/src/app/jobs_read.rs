//! Reading jobs as they are recorded: the one reading `wait` and the removal of
//! a work copy share.
//!
//! ```text
//!   found(read) ── one read: read(tx) ──> Found { jobs, now }
//! ```
//!
//! # Invariants
//!
//! - Nothing is written, and nothing is previewed: a job is as the record
//!   says. The daemon holds the line and ends the jobs whose owner has died
//!   as it reaps, so what it records is what is read here (in the daemon, the
//!   live jobs are its memory).
//! - Whether a job is alive is the reap's, made where it is written. This
//!   module does not build a job's state by hand.
//!
//! # Errors
//!
//! [`StoreError`] when the store cannot be read, or what `read` fails with.

use super::context::App;
use super::ports::{Clock, Store, StoreError, StoreTx};
use crate::domain::job::Job;
use crate::domain::time::Timestamp;

/// The jobs a read found, and the time it found them at.
pub(super) struct Found {
    pub(super) jobs: Vec<Job>,
    pub(super) now: Timestamp,
}

impl<S: Store, C: Clock, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T> {
    /// Reads the jobs with `read` in one read, and the time it was made at.
    pub(super) async fn found(
        &self,
        read: impl FnOnce(&dyn StoreTx) -> Result<Vec<Job>, StoreError> + Send + 'static,
    ) -> Result<Found, StoreError> {
        let jobs = self.ports.store.read(read).await?;
        Ok(Found {
            jobs,
            now: self.ports.clock.now(),
        })
    }
}
