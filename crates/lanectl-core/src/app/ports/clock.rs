//! The clock port: the time now, and waiting for a length of time.
//!
//! ```text
//!   use case ── now() ──────────> Timestamp          read once per decision
//!            ── steady_now() ───> Timestamp          on a timeline that never steps
//!            ── sleep(span) ────> (resolves later)   raced against signals
//! ```
//!
//! # Invariants
//!
//! - [`Clock::now`] is the only source of the time of day for a use case, and
//!   it is passed to the domain as a value. Deadlines are computed from one
//!   reading as a [`Timestamp`] and compared against later readings, so a
//!   sleep that ends early or late does not move a deadline.
//! - The deadline of a wait for a slot or for other jobs is measured on
//!   [`Clock::steady_now`], which never steps: a step of the wall clock
//!   forward does not end such a wait before its limit, and one backwards
//!   does not make it longer.
//! - [`Clock::sleep`] is cancel safe: dropping the future before it resolves
//!   has no effect other than not waiting. It does not block the thread.

use std::future::Future;

use crate::domain::time::{Span, Timestamp};

/// The time now and a way to wait.
pub trait Clock: Send + Sync {
    /// The current time. It is read from the wall clock, which can step; the
    /// domain treats a step backwards as no time having passed.
    fn now(&self) -> Timestamp;

    /// A point on a timeline that only moves forward, at the pace of
    /// [`sleep`](Self::sleep), from an origin of its own: it is for measuring
    /// how long has passed, never a time of day, and is not stored. A clock
    /// whose `now` cannot step may give `now`.
    fn steady_now(&self) -> Timestamp {
        self.now()
    }

    /// Resolves after `span`, or soon after when the machine is busy. Dropping
    /// the future cancels the wait.
    fn sleep(&self, span: Span) -> impl Future<Output = ()> + Send;
}
