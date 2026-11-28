//! The store port: the durable record of jobs, leases, events and the
//! daemon's own life, read and written one transaction at a time.
//!
//! The caller hands the store a closure and the store runs it inside one
//! transaction, so reading, deciding with the domain and writing happen
//! together:
//!
//! ```text
//!   Store::read(f)   begin (deferred) ── f(&dyn StoreTx) ── end        nothing is written
//!   Store::write(f)  begin (immediate) ─ f(&mut dyn StoreTx) ─┬─ Ok  ──> commit
//!                                                              └─ Err ──> roll back
//! ```
//!
//! The closure builds a [`Queue`](crate::domain::queue::Queue) from what
//! [`StoreTx`] reads, calls the queue's transitions and writes the values they
//! return. [`StoreTx`] has no search of its own: which lease an id points at, and
//! how a state is composed, are the domain's decisions.
//!
//! The daemon's life is kept beside the jobs: watch events (appended, never
//! changed) and one beat, the record of the daemon that last started.
//!
//! # Invariants
//!
//! - A write is atomic. When the closure returns `Err`, none of its writes is
//!   kept, so a job and its events never disagree after a failure.
//! - The closure runs at most once, on a thread the store chooses, while it
//!   holds the transaction. It must be short and must not wait for anything
//!   outside the store.
//! - Dropping the future of [`Store::read`] or [`Store::write`] is safe. A
//!   request that has not started is discarded and changes nothing. A write
//!   that has started runs to its commit, because stopping half way would
//!   leave a half-applied state; so a caller that gave up may still find its
//!   write committed.
//! - The methods are `async` and do not block the polling thread; the adapter
//!   does its blocking work on a thread of its own.
//! - A row that cannot be mapped to a domain value is
//!   [`StoreError::Corrupt`], not a panic and not a skipped row.
//!
//! # Errors
//!
//! One [`StoreError`] variant per kind of step that failed, each keeping the
//! cause. [`StoreError::Busy`] means another process held the store past its
//! timeout; it is the one failure a caller may expect and wait out.
//! "Not found" is never an error here: it is `None` from a [`StoreTx`] read or
//! a `NotFound` decision of the domain.

use std::future::Future;

use thiserror::Error;

use super::SourceError;
use crate::domain::event::Event;
use crate::domain::ids::{JobId, LeaseId};
use crate::domain::job::Job;
use crate::domain::lease::Lease;
use crate::domain::watch::{DaemonBeat, WatchEvent};

/// Why a store operation failed.
#[derive(Debug, Error)]
pub enum StoreError {
    /// The store could not be opened.
    #[error("the store could not be opened")]
    Open(#[source] SourceError),
    /// The store's schema could not be brought up to date.
    #[error("the store could not be migrated")]
    Migrate(#[source] SourceError),
    /// A transaction could not begin.
    #[error("a transaction could not begin")]
    Begin(#[source] SourceError),
    /// A read or a write inside a transaction failed.
    #[error("a query failed")]
    Query(#[source] SourceError),
    /// A transaction could not commit.
    #[error("a transaction could not commit")]
    Commit(#[source] SourceError),
    /// Another process held the store past the timeout.
    #[error("the store was busy past its timeout")]
    Busy(#[source] SourceError),
    /// The request was discarded before it started, because its caller gave up.
    #[error("the request was cancelled before it started")]
    Cancelled,
    /// The store has been closed.
    #[error("the store is closed")]
    Closed,
    /// A stored row does not map to a domain value.
    #[error("a stored row is not a valid record")]
    Corrupt(#[source] SourceError),
}

/// What a closure can do inside one transaction.
///
/// Reading takes `&self` and writing takes `&mut self`, so a closure given a
/// `&dyn StoreTx` by [`Store::read`] cannot write.
pub trait StoreTx {
    /// The jobs that are waiting or running.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn live_jobs(&self) -> Result<Vec<Job>, StoreError>;

    /// The leases that are active.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn active_leases(&self) -> Result<Vec<Lease>, StoreError>;

    /// The job with this id in whatever state it is in, or `None`.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn job(&self, id: JobId) -> Result<Option<Job>, StoreError>;

    /// The lease with this id, active or ended, or `None`.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn lease(&self, id: LeaseId) -> Result<Option<Lease>, StoreError>;

    /// Stores `job`, replacing the job of the same id.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_job(&mut self, job: &Job) -> Result<(), StoreError>;

    /// Stores `lease`, replacing the lease of the same id.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_lease(&mut self, lease: &Lease) -> Result<(), StoreError>;

    /// Appends `event` to the record of what happened. Events are never
    /// changed or removed.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn append_event(&mut self, event: &Event) -> Result<(), StoreError>;

    /// Appends `event` to the record of what the daemon did. Like the events of
    /// jobs, watch events are never changed or removed.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn append_watch_event(&mut self, event: &WatchEvent) -> Result<(), StoreError>;

    /// Stores `beat` as the one record of the daemon, replacing the one that
    /// was there.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_daemon_beat(&mut self, beat: &DaemonBeat) -> Result<(), StoreError>;

    /// The daemon's beat, or `None` when no daemon ever wrote one.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn daemon_beat(&self) -> Result<Option<DaemonBeat>, StoreError>;
}

/// A durable store that runs closures inside transactions.
pub trait Store: Send + Sync {
    /// Runs `f` in a read transaction and returns what it returns.
    fn read<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static;

    /// Runs `f` in a write transaction: it commits when `f` returns `Ok` and
    /// rolls back when `f` returns `Err`.
    fn write<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&mut dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static;
}
