//! The clock port: the time now, and waiting for a length of time.
//!
//! ```text
//!   use case ── now() ──────────> Timestamp          read once per decision
//!            ── sleep(span) ────> (resolves later)   raced against signals
//! ```
//!
//! # Invariants
//!
//! - [`Clock::now`] is the only source of time for a use case, and it is
//!   passed to the domain as a value. Deadlines are computed from one reading
//!   as a [`Timestamp`] and compared against later readings, so a sleep that
//!   ends early or late does not move a deadline.
//! - [`Clock::sleep`] is cancel safe: dropping the future before it resolves
//!   has no effect other than not waiting. It does not block the thread.

use std::future::Future;

use crate::domain::time::{Span, Timestamp};

/// The time now and a way to wait.
pub trait Clock: Send + Sync {
    /// The current time. It is read from the wall clock, which can step; the
    /// domain treats a step backwards as no time having passed.
    fn now(&self) -> Timestamp;

    /// Resolves after `span`, or soon after when the machine is busy. Dropping
    /// the future cancels the wait.
    fn sleep(&self, span: Span) -> impl Future<Output = ()> + Send;
}
