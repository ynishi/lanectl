//! A request for a slot and everything that happens to it.
//!
//! A [`Job`] is what a requester asked for ([`JobSpec`]) and where that request
//! stands ([`JobState`]). Its state moves one way:
//!
//! ```text
//!                 ┌──────────────> Cancelled   the requester gave up
//!   Queued ───────┼──────────────> Dropped     the waiting was abandoned
//!     │           │
//!     └─> Running ┬──────────────> Finished    the command ran, or the lease was given back
//!                 └──────────────> Expired     the holder was lost
//! ```
//!
//! The transitions are not methods of [`Job`] that anyone can call. They are
//! driven by the [`Queue`](super::queue::Queue), which changes a job and its
//! lease together, and each returns the [`Event`](super::event::Event) of the
//! change.
//!
//! # Invariants
//!
//! - A job's request never changes; only its state does.
//! - A state carries the times and reasons that belong to it and nothing else,
//!   so a running job has no end and a finished job has no deadline.
//! - A job leaves `Queued` for `Running` only through a granted lease, and
//!   leaves `Running` only together with that lease.
//! - [`Job::waiter_liveness`] is the one place that decides whether a waiting
//!   job should stay in the queue.
//! - [`JobCourse::of`] is the one place that turns a job's times into how long
//!   it waited and ran, and how it stands or ended.

mod course;
mod outcome;
mod spec;
mod stage;

pub use course::{JobCourse, JobOutcome, RunSpan, WaitSpan};
pub use outcome::{
    CancelReason, ChildExit, InvalidSignalNumber, JobEnd, RunOutcome, Signal, SpawnFailure,
    TerminationSignal, WaiterExpiry, WaiterLiveness,
};
pub use spec::{CommandLine, JobSpec, Priority, Work, WorkKind};
pub(in crate::domain) use stage::{JobStage, QueuedJob, RunningJob};

use super::ids::{JobId, LeaseId, ResourceClass, WorkspaceKey};
use super::lease::LeaseExpiry;
use super::owner::{Owner, OwnerState};
use super::time::{Span, Timestamp};

/// Where a job stands. Each state carries its own times and reasons.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "status", rename_all = "snake_case")
)]
pub enum JobState {
    /// Waiting in the queue for a slot.
    Queued {
        /// When the job entered the queue.
        queued_at: Timestamp,
        /// The last time its requester showed it was still waiting.
        seen_at: Timestamp,
    },
    /// Holding a slot and running.
    Running {
        /// When the job entered the queue.
        queued_at: Timestamp,
        /// When it got its slot.
        started_at: Timestamp,
        /// The lease that holds the slot.
        lease: LeaseId,
    },
    /// Ended after running.
    Finished {
        /// When the job entered the queue.
        queued_at: Timestamp,
        /// When it got its slot.
        started_at: Timestamp,
        /// When it ended.
        finished_at: Timestamp,
        /// How it ended.
        end: JobEnd,
    },
    /// Its requester stopped waiting before it got a slot.
    Cancelled {
        /// When the job entered the queue.
        queued_at: Timestamp,
        /// When it was cancelled.
        at: Timestamp,
        /// Why.
        reason: CancelReason,
    },
    /// Removed from the queue while still waiting.
    Dropped {
        /// When the job entered the queue.
        queued_at: Timestamp,
        /// When it was removed.
        at: Timestamp,
        /// Why.
        reason: WaiterExpiry,
    },
    /// Lost its slot because its holder was lost.
    Expired {
        /// When the job entered the queue.
        queued_at: Timestamp,
        /// When it got its slot.
        started_at: Timestamp,
        /// When the lease expired.
        at: Timestamp,
        /// Why.
        reason: LeaseExpiry,
    },
}

/// One request for a slot. The store keeps it in the stored form of
/// `restore`, which checks it on the way back.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(
        into = "super::restore::StoredJob",
        try_from = "super::restore::StoredJob"
    )
)]
pub struct Job {
    id: JobId,
    spec: JobSpec,
    state: JobState,
}

impl Job {
    /// The job's id.
    pub fn id(&self) -> JobId {
        self.id
    }

    /// The whole request.
    pub fn spec(&self) -> &JobSpec {
        &self.spec
    }

    /// Who asked.
    pub fn owner(&self) -> &Owner {
        self.spec.owner()
    }

    /// What is to be done.
    pub fn work(&self) -> &Work {
        self.spec.work()
    }

    /// Where it is done.
    pub fn workspace(&self) -> &WorkspaceKey {
        self.spec.workspace()
    }

    /// Which kind of slot it needs.
    pub fn class(&self) -> &ResourceClass {
        self.spec.class()
    }

    /// How urgent it is.
    pub fn priority(&self) -> Priority {
        self.spec.priority()
    }

    /// Where the job stands now.
    pub fn state(&self) -> &JobState {
        &self.state
    }

    /// When the job entered the queue.
    pub fn queued_at(&self) -> Timestamp {
        match &self.state {
            JobState::Queued { queued_at, .. }
            | JobState::Running { queued_at, .. }
            | JobState::Finished { queued_at, .. }
            | JobState::Cancelled { queued_at, .. }
            | JobState::Dropped { queued_at, .. }
            | JobState::Expired { queued_at, .. } => *queued_at,
        }
    }

    /// When the job ended, in whatever way, or `None` while it waits or runs.
    pub fn ended_at(&self) -> Option<Timestamp> {
        match &self.state {
            JobState::Queued { .. } | JobState::Running { .. } => None,
            JobState::Finished { finished_at, .. } => Some(*finished_at),
            JobState::Cancelled { at, .. }
            | JobState::Dropped { at, .. }
            | JobState::Expired { at, .. } => Some(*at),
        }
    }

    /// The newest time recorded in the job's state: when it was queued, last
    /// seen waiting, started, ended or removed. It says when the job last made
    /// use of its workspace, for deciding whether the workspace has been idle.
    pub fn last_activity(&self) -> Timestamp {
        match &self.state {
            JobState::Queued { queued_at, seen_at } => (*queued_at).max(*seen_at),
            JobState::Running {
                queued_at,
                started_at,
                ..
            } => (*queued_at).max(*started_at),
            JobState::Finished {
                queued_at,
                started_at,
                finished_at,
                ..
            } => (*queued_at).max(*started_at).max(*finished_at),
            JobState::Cancelled { queued_at, at, .. } | JobState::Dropped { queued_at, at, .. } => {
                (*queued_at).max(*at)
            }
            JobState::Expired {
                queued_at,
                started_at,
                at,
                ..
            } => (*queued_at).max(*started_at).max(*at),
        }
    }

    /// Decides whether a waiting job stays in the queue.
    ///
    /// - An owner that is gone or replaced ends the wait: nobody is left to be
    ///   served.
    /// - An owner that is alive, or whose state is unknown, keeps the wait only
    ///   while `seen_at` is no older than `stale_after`. A requester that has
    ///   stopped polling is not waiting, and a stalled process must not hold the
    ///   line while slots free up behind it. Dropping a wait is safe even for a
    ///   live owner, because nothing is running on its behalf.
    /// - A job that is not queued is not waiting, so there is nothing to drop:
    ///   the answer is [`WaiterLiveness::Alive`].
    ///
    /// `owner_state` comes from [`Owner::assess`] on this job's owner.
    pub fn waiter_liveness(
        &self,
        now: Timestamp,
        owner_state: OwnerState,
        stale_after: Span,
    ) -> WaiterLiveness {
        let JobState::Queued { seen_at, .. } = self.state else {
            return WaiterLiveness::Alive;
        };
        match owner_state {
            OwnerState::Gone => WaiterLiveness::Expired(WaiterExpiry::OwnerGone),
            OwnerState::Replaced => WaiterLiveness::Expired(WaiterExpiry::OwnerReplaced),
            OwnerState::Alive | OwnerState::Unknown => {
                if now > seen_at.saturating_add(stale_after) {
                    WaiterLiveness::Expired(WaiterExpiry::SeenStale)
                } else {
                    WaiterLiveness::Alive
                }
            }
        }
    }

    /// Puts a job together from its parts, for [`restore`](super::restore),
    /// which has checked that the state fits the request.
    #[cfg(feature = "infra")]
    pub(in crate::domain) fn from_parts(id: JobId, spec: JobSpec, state: JobState) -> Self {
        Self { id, spec, state }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{at, queued_job};

    const STALE: Span = Span::from_secs(30);

    #[test]
    fn a_dead_owner_ends_the_wait_with_a_reason_distinct_from_staleness() {
        let (job, _) = queued_job(1, at(0));
        assert_eq!(
            job.job().waiter_liveness(at(1), OwnerState::Gone, STALE),
            WaiterLiveness::Expired(WaiterExpiry::OwnerGone)
        );
        assert_eq!(
            job.job()
                .waiter_liveness(at(1), OwnerState::Replaced, STALE),
            WaiterLiveness::Expired(WaiterExpiry::OwnerReplaced)
        );
        assert_ne!(WaiterExpiry::SeenStale, WaiterExpiry::OwnerGone);
    }

    #[test]
    fn a_live_owner_whose_wait_was_last_seen_too_long_ago_is_stale() {
        let (job, _) = queued_job(1, at(100));
        // seen at 100 s, stale after 30 s: at 131 s it is overdue.
        let verdict = job.job().waiter_liveness(at(131), OwnerState::Alive, STALE);
        assert_eq!(verdict, WaiterLiveness::Expired(WaiterExpiry::SeenStale));
        let unknown = job
            .job()
            .waiter_liveness(at(131), OwnerState::Unknown, STALE);
        assert_eq!(unknown, WaiterLiveness::Expired(WaiterExpiry::SeenStale));
    }

    #[test]
    fn a_wait_seen_within_the_limit_stays_whatever_a_live_or_unknown_owner() {
        let (job, _) = queued_job(1, at(100));
        for state in [OwnerState::Alive, OwnerState::Unknown] {
            // Exactly at the limit is still on time; one second later is not.
            assert_eq!(
                job.job().waiter_liveness(at(130), state, STALE),
                WaiterLiveness::Alive
            );
            assert_eq!(
                job.job().waiter_liveness(at(131), state, STALE),
                WaiterLiveness::Expired(WaiterExpiry::SeenStale)
            );
        }
    }

    #[test]
    fn showing_the_wait_again_moves_the_deadline() {
        let (mut job, _) = queued_job(1, at(100));
        job.seen(at(125));
        assert_eq!(
            job.job().waiter_liveness(at(150), OwnerState::Alive, STALE),
            WaiterLiveness::Alive
        );
        assert_eq!(
            job.job().waiter_liveness(at(156), OwnerState::Alive, STALE),
            WaiterLiveness::Expired(WaiterExpiry::SeenStale)
        );
    }

    #[test]
    fn the_last_activity_of_a_job_is_the_newest_time_its_state_records() {
        let (mut queued, _) = queued_job(1, at(100));
        assert_eq!(queued.job().last_activity(), at(100));
        queued.seen(at(125));
        assert_eq!(queued.job().last_activity(), at(125));
        let (running, _) = queued.start(
            crate::domain::testkit::lease_id(1),
            at(130),
            crate::domain::lane::Slot::Capacity,
        );
        assert_eq!(running.job().last_activity(), at(130));
        let (cancelled, _) = queued_job(2, at(10)).0.cancel(at(40), CancelReason::NoWait);
        assert_eq!(cancelled.last_activity(), at(40));
        let dropped = crate::domain::testkit::dropped_job(3, WaiterExpiry::SeenStale);
        assert_eq!(dropped.last_activity(), at(1));
    }

    #[test]
    fn a_job_that_is_not_waiting_has_no_waiter_to_drop() {
        let (job, _) = queued_job(1, at(0));
        let (running, _) = job.start(
            crate::domain::testkit::lease_id(1),
            at(5),
            crate::domain::lane::Slot::Capacity,
        );
        assert_eq!(
            running
                .job()
                .waiter_liveness(at(1_000), OwnerState::Gone, STALE),
            WaiterLiveness::Alive
        );
    }
}
