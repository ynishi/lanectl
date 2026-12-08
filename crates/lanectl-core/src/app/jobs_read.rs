//! Reading jobs the way the next writing command would find them: the one
//! reading `wait` and the removal of a work copy share.
//!
//! ```text
//!   found(read) ── reclaimed(): the processes that matter observed, outside any transaction
//!               ── one read: the reap previewed ─ read(tx) ─ Reaped::settle ──> Found { jobs, now }
//! ```
//!
//! # Invariants
//!
//! - Nothing is written. A job whose owner has died is shown as ended
//!   ([`Reaped::settle`](crate::domain::queue::Reaped::settle)) before anything
//!   has written that; the next writing command writes it.
//! - The jobs and the reaping are of one moment: what `read` returns is read in
//!   the same transaction as the reaping is previewed in.
//! - Whether a job is alive is the reap's. This module does not build a job's
//!   state by hand.
//!
//! # Errors
//!
//! [`StoreError`] when the store cannot be read, or what `read` fails with.

use super::context::App;
use super::ports::{Clock, ProcessTable, Store, StoreError, StoreTx};
use crate::domain::job::Job;
use crate::domain::time::Timestamp;

/// The jobs a read found, as the next writing command would find them, and the
/// time it found them at.
pub(super) struct Found {
    pub(super) jobs: Vec<Job>,
    pub(super) now: Timestamp,
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// Reclaims in the way of `status` (the observing outside any
    /// transaction, then the reaping previewed in one read) and reads the jobs
    /// with `read` in that same read, so they and the reaping are of one
    /// moment. The jobs come back settled.
    pub(super) async fn found(
        &self,
        read: impl FnOnce(&dyn StoreTx) -> Result<Vec<Job>, StoreError> + Send + 'static,
    ) -> Result<Found, StoreError> {
        self.reading_reaped(move |tx, now, reaped| {
            Ok(Found {
                jobs: reaped.settle(read(tx)?),
                now,
            })
        })
        .await
    }
}
