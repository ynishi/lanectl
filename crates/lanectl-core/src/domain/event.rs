//! The record of what happened to a job, with when.
//!
//! Every change of a job's state is one [`Event`], created by the same
//! transition that changes the state, so the log and the state cannot drift
//! apart: a transition that returns a new [`Job`](super::job::Job) returns its
//! event with it, and a caller that stores one stores the other.
//!
//! ```text
//!   JobQueued ──> LeaseGranted ──> JobFinished
//!       │              │
//!       │              └─────────> LeaseExpired       (the holder was lost)
//!       ├─────────────────────────> JobCancelled      (the requester gave up)
//!       └─────────────────────────> WaiterDropped     (the waiting was abandoned)
//! ```
//!
//! # Invariants
//!
//! - Each event carries the job's id and the time of the change.
//! - The time a job waited is `LeaseGranted.at - JobQueued.at`; the time it ran
//!   is `JobFinished.at - LeaseGranted.at`. Both are read from the events, so
//!   waiting and running are measured apart.

use super::ids::JobId;
use super::job::{CancelReason, JobEnd, WaiterExpiry};
use super::lease::LeaseExpiry;
use super::time::Timestamp;

/// One change of a job's state, with its time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The job entered the queue.
    JobQueued {
        /// The job.
        job: JobId,
        /// When it was queued.
        at: Timestamp,
    },
    /// The job got a slot and started running.
    LeaseGranted {
        /// The job.
        job: JobId,
        /// When the slot was granted.
        at: Timestamp,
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

impl Event {
    /// The job this event is about.
    pub fn job(&self) -> JobId {
        match self {
            Self::JobQueued { job, .. }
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
            Event::LeaseGranted { job, at: at(2) },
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
        ];
        let times: Vec<_> = events.iter().map(Event::at).collect();
        assert_eq!(times, (1..=6).map(at).collect::<Vec<_>>());
        assert!(events.iter().all(|e| e.job() == job));
    }
}
