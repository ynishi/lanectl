//! The record of what happened to a job, with when.
//!
//! Every change of a job's state is one [`Event`], created by the same
//! transition that changes the state, so the log and the state cannot drift
//! apart: a transition that returns a new [`Job`](super::job::Job) returns its
//! event with it, and a caller that stores one stores the other.
//!
//! ```text
//!   JobQueued ──> LeaseGranted (slot: capacity | burst) ──> JobFinished
//!       │              │
//!       │              └─────────> LeaseExpired       (the holder was lost)
//!       ├── JobWaiting (0 or more, while it waits: the kind of reason, and how many are ahead)
//!       ├─────────────────────────> JobCancelled      (the requester gave up)
//!       └─────────────────────────> WaiterDropped     (the waiting was abandoned)
//! ```
//!
//! # Invariants
//!
//! - Each event carries the job's id and the time of the change.
//! - `JobWaiting` does not change the job's state: it says only why the job
//!   waits at that time. Which waits it is written for is decided by
//!   [`Voice::record`](super::queue::Voice::record).
//! - The time a job waited is `LeaseGranted.at - JobQueued.at`; the time it ran
//!   is `JobFinished.at - LeaseGranted.at`. Both are read from the events, so
//!   waiting and running are measured apart.

use super::ids::JobId;
use super::job::{CancelReason, JobEnd, WaiterExpiry};
use super::lane::Slot;
use super::lease::LeaseExpiry;
use super::names::named;
use super::queue::WaitKind;
use super::time::Timestamp;

/// Why a job waited, as the record keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct JobWaiting {
    /// The kind of reason it had no slot.
    pub kind: WaitKind,
    /// How many jobs it competed with were ahead of it.
    pub ahead: usize,
}

/// One change of a job's state, with its time.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "kind", rename_all = "snake_case")
)]
pub enum Event {
    /// The job entered the queue.
    JobQueued {
        /// The job.
        job: JobId,
        /// When it was queued.
        at: Timestamp,
    },
    /// The job is in the line and says why it has no slot.
    JobWaiting {
        /// The job.
        job: JobId,
        /// When it said so.
        at: Timestamp,
        /// What it said.
        waiting: JobWaiting,
    },
    /// The job got a slot and started running.
    LeaseGranted {
        /// The job.
        job: JobId,
        /// When the slot was granted.
        at: Timestamp,
        /// Whether the slot was within the lane's capacity or above it, up to
        /// its burst. The last grant above a capacity is read from these.
        slot: Slot,
    },
    /// The job ended: its command ran to an outcome, or its manual lease was
    /// given back.
    JobFinished {
        /// The job.
        job: JobId,
        /// When it ended.
        at: Timestamp,
        /// How it ended.
        end: JobEnd,
    },
    /// The job's lease was taken away because its holder was lost.
    LeaseExpired {
        /// The job.
        job: JobId,
        /// When the lease expired.
        at: Timestamp,
        /// Why it expired.
        reason: LeaseExpiry,
    },
    /// The requester stopped waiting.
    JobCancelled {
        /// The job.
        job: JobId,
        /// When it was cancelled.
        at: Timestamp,
        /// Why it was cancelled.
        reason: CancelReason,
    },
    /// The waiting job was removed from the queue.
    WaiterDropped {
        /// The job.
        job: JobId,
        /// When it was removed.
        at: Timestamp,
        /// Why it was removed.
        reason: WaiterExpiry,
    },
}

named! {
    /// The kind of an [`Event`], without what the event carries. The name of a
    /// kind is what the record keeps and what `log --kind` takes, so it never
    /// changes for a kind that exists. [`ALL`](Self::ALL) lists the kinds in
    /// the order of the life of a job.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum EventKind {
        /// [`Event::JobQueued`].
        JobQueued => "job_queued",
        /// [`Event::JobWaiting`].
        JobWaiting => "job_waiting",
        /// [`Event::LeaseGranted`].
        LeaseGranted => "lease_granted",
        /// [`Event::JobFinished`].
        JobFinished => "job_finished",
        /// [`Event::LeaseExpired`].
        LeaseExpired => "lease_expired",
        /// [`Event::JobCancelled`].
        JobCancelled => "job_cancelled",
        /// [`Event::WaiterDropped`].
        WaiterDropped => "waiter_dropped",
    }
}

impl Event {
    /// The kind of this event.
    pub fn kind(&self) -> EventKind {
        match self {
            Self::JobQueued { .. } => EventKind::JobQueued,
            Self::JobWaiting { .. } => EventKind::JobWaiting,
            Self::LeaseGranted { .. } => EventKind::LeaseGranted,
            Self::JobFinished { .. } => EventKind::JobFinished,
            Self::LeaseExpired { .. } => EventKind::LeaseExpired,
            Self::JobCancelled { .. } => EventKind::JobCancelled,
            Self::WaiterDropped { .. } => EventKind::WaiterDropped,
        }
    }

    /// The job this event is about.
    pub fn job(&self) -> JobId {
        match self {
            Self::JobQueued { job, .. }
            | Self::JobWaiting { job, .. }
            | Self::LeaseGranted { job, .. }
            | Self::JobFinished { job, .. }
            | Self::LeaseExpired { job, .. }
            | Self::JobCancelled { job, .. }
            | Self::WaiterDropped { job, .. } => *job,
        }
    }

    /// When it happened.
    pub fn at(&self) -> Timestamp {
        match self {
            Self::JobQueued { at, .. }
            | Self::JobWaiting { at, .. }
            | Self::LeaseGranted { at, .. }
            | Self::JobFinished { at, .. }
            | Self::LeaseExpired { at, .. }
            | Self::JobCancelled { at, .. }
            | Self::WaiterDropped { at, .. } => *at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{at, job_id};

    #[test]
    fn every_variant_reports_its_job_and_time() {
        let job = job_id(5);
        let events = [
            Event::JobQueued { job, at: at(1) },
            Event::LeaseGranted {
                job,
                at: at(2),
                slot: Slot::Capacity,
            },
            Event::JobFinished {
                job,
                at: at(3),
                end: JobEnd::Released { result: None },
            },
            Event::LeaseExpired {
                job,
                at: at(4),
                reason: LeaseExpiry::OwnerGone,
            },
            Event::JobCancelled {
                job,
                at: at(5),
                reason: CancelReason::NoWait,
            },
            Event::WaiterDropped {
                job,
                at: at(6),
                reason: WaiterExpiry::SeenStale,
            },
            Event::JobWaiting {
                job,
                at: at(7),
                waiting: JobWaiting {
                    kind: WaitKind::BehindOthers,
                    ahead: 1,
                },
            },
        ];
        let times: Vec<_> = events.iter().map(Event::at).collect();
        assert_eq!(times, (1..=7).map(at).collect::<Vec<_>>());
        assert!(events.iter().all(|e| e.job() == job));
        let kinds: Vec<_> = events.iter().map(Event::kind).collect();
        for kind in EventKind::ALL {
            assert_eq!(
                kinds.iter().filter(|seen| **seen == kind).count(),
                1,
                "{kind:?} is the kind of one event"
            );
        }
    }
}
