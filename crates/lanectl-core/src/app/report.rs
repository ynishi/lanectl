//! What `run` and `acquire` report when they finish, as closed sets of values.
//!
//! A report is a sum type, so the command that prints it and picks an exit code
//! matches on the variant instead of reading optional fields. An outcome that a
//! caller must tell apart from the others is a variant; only a failure of
//! lanectl itself is an `Err` (see [`RunError`](super::RunError)).
//!
//! ```text
//!   run     Ran(ChildExit)               the command ran and ended
//!           NotStarted { .., source }    the command could not be started
//!           Cancelled { end, last }      stopped waiting: timeout or signal, and where it stood last
//!           Unservable(position)         no slot can come by waiting; it did not wait
//!           WaiterGone(WaiterGone)       the wait was removed by someone else
//!           ChildUntracked(Untracked)    the child was stopped because it could not be recorded
//!
//!   acquire Granted { lease }            a slot is held; give the id back with `release`
//!           Busy { ahead, reason }       no slot now, and the caller did not want to wait
//!           Unservable(position)         no slot can come by waiting (a call that waits or not)
//!           Cancelled / WaiterGone       as for run
//! ```
//!
//! # Invariants
//!
//! - [`WaitEnd`] has no variant for "did not want to wait": that refusal is
//!   [`AcquireReport::Busy`], which only a call that was not allowed to wait
//!   can produce.
//! - [`AcquireReport::Busy`] never carries a reason that waiting cannot
//!   change: such a call is [`AcquireReport::Unservable`], whether it waits or
//!   not (see [`WaitReason::outlook`]). The one place that decides this is the
//!   placement of the call (`waiting`), so the type does not forbid a `Busy`
//!   with such a reason; a test does.
//! - A wait that another process dropped is [`WaiterGone`], whatever stopped the
//!   caller first; the dropped state is never replaced by a cancellation.

use super::ports::{IdentifyError, LanesError, RunnerError, StoreError};
use crate::domain::ids::LeaseId;
use crate::domain::job::{ChildExit, Signal, SpawnFailure, WaiterExpiry};
use crate::domain::lease::LeaseEnd;
use crate::domain::queue::{LinePosition, Overrun, WaitReason};

/// Why a caller stopped waiting for a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum WaitEnd {
    /// Its waiting time ran out.
    Timeout,
    /// A signal told it to stop.
    Signal(Signal),
}

/// Why a caller's place in the line was no longer there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum WaiterGone {
    /// Someone else removed it, for this reason.
    Dropped(WaiterExpiry),
    /// The store holds no such waiting job.
    NotFound,
}

/// Why a child was stopped by lanectl because it could not be recorded.
#[derive(Debug)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Untracked {
    /// The child exists but could not be identified, so it could not be added to
    /// the holder's evidence.
    Unidentified(IdentifyError),
    /// The lease had already ended, in this way.
    LeaseEnded(LeaseEnd),
    /// The store holds no such lease.
    LeaseNotFound,
    /// The write that adds the child failed.
    NotWritten(StoreError),
    /// The daemon could not be asked to add the child, or did not.
    NotRecorded(LanesError),
}

/// How a `run` ended.
#[derive(Debug)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum RunReport {
    /// The command ran and ended this way.
    Ran(ChildExit),
    /// The command could not be started.
    NotStarted {
        /// How the failure is recorded.
        failure: SpawnFailure,
        /// The cause.
        source: RunnerError,
    },
    /// The caller stopped waiting before a slot was free.
    Cancelled {
        /// Why it stopped.
        end: WaitEnd,
        /// Where it stood at its last poll.
        last: LinePosition,
    },
    /// No slot can come by waiting, so the caller was taken out of the line at
    /// once: this is where it stood.
    Unservable(LinePosition),
    /// The caller's place in the line was gone.
    WaiterGone(WaiterGone),
    /// The child was stopped because lanectl could not record it.
    ChildUntracked(Untracked),
    /// The daemon said the slot was held past its limit, so the child was sent
    /// SIGTERM (and SIGKILL after the grace period), and ended this way.
    OverLimit {
        /// How the child ended.
        exit: ChildExit,
        /// The limit, and how long the slot had been held.
        overrun: Overrun,
    },
}

/// How an `acquire` ended.
#[derive(Debug)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum AcquireReport {
    /// The slot is held under this lease.
    Granted {
        /// The lease to heartbeat and release.
        lease: LeaseId,
    },
    /// No slot was free and the caller did not wait.
    Busy {
        /// How many jobs it competes with were ahead of it.
        ahead: usize,
        /// Why it has no slot.
        reason: WaitReason,
    },
    /// The caller stopped waiting before a slot was free.
    Cancelled {
        /// Why it stopped.
        end: WaitEnd,
        /// Where it stood at its last poll.
        last: LinePosition,
    },
    /// No slot can come by waiting, so the caller was taken out of the line at
    /// once: this is where it stood.
    Unservable(LinePosition),
    /// The caller's place in the line was gone.
    WaiterGone(WaiterGone),
}
