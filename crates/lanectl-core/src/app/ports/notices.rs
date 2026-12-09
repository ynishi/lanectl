//! The notices port: what a call says to the person who started it while it
//! waits, or when it does not wait for a slot of its own.
//!
//! ```text
//!   run / acquire ──> Narration::next ──> Voice ──> WaitNote::Voice      ──┐
//!   run, inside a slot of another ─────────────> WaitNote::Nested         ──┼─> WaitNotices::say ──> stderr
//!   run, nesting could not be told ────────────> WaitNote::NestingUnknown ──┘
//!   wait, at its start ────────────────────────> WaitNote::Watching
//!   wait, when Reminder::due says so ──────────> WaitNote::StillWatching
//! ```
//!
//! # Invariants
//!
//! - A note carries values the domain decided ([`Voice`], the lease and the
//!   holder of [`Nesting::Inside`](crate::domain::guard::Nesting), the reason of
//!   [`NestingUnknown`], the number of jobs `wait` follows and the length it has
//!   waited). An adapter turns each into a sentence; it does not decide whether
//!   to speak, count time or read the store.
//! - [`WaitNotices::say`] is called after the write that decided it has
//!   committed, never inside a transaction, and never with [`Voice::Quiet`].
//! - Saying is not allowed to fail the call: it returns nothing, so a closed
//!   standard error is the adapter's to ignore.

use crate::domain::guard::NestingUnknown;
use crate::domain::ids::{LeaseId, OwnerName};
use crate::domain::queue::Voice;
use crate::domain::time::Span;

/// One thing a call says.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum WaitNote {
    /// What a wait says at a poll (never [`Voice::Quiet`]).
    Voice(Voice),
    /// The call runs its command inside the slot of a lease, taking none.
    Nested {
        /// The lease whose slot it runs in.
        lease: LeaseId,
        /// Who holds it.
        holder: OwnerName,
    },
    /// It could not be told whether the call is inside a slot, so it takes a
    /// place in the line of its own.
    NestingUnknown(NestingUnknown),
    /// `wait` began to follow jobs that have not ended.
    Watching {
        /// How many it follows.
        live: usize,
    },
    /// `wait` still follows jobs, after `Reminder::due` said it is time to say
    /// so.
    StillWatching {
        /// How many of them have not ended.
        live: usize,
        /// How long the wait has lasted.
        waited: Span,
    },
}

/// Where the notes of a call go.
pub trait WaitNotices: Send + Sync {
    /// Says `note`.
    fn say(&self, note: &WaitNote);
}

/// Says nothing: what `run` and `acquire` give `run_with` and `acquire_with`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Silent;

impl WaitNotices for Silent {
    fn say(&self, _note: &WaitNote) {}
}
