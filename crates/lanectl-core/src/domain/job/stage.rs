//! A job seen in one state, so a transition cannot be applied to the wrong one.
//!
//! [`Job`] holds its state as an enum, which is right for reading. A
//! transition, though, is only defined for one state: a job can be started only
//! while queued, finished only while running. These two wrappers carry the
//! state's own fields next to the [`Job`], so each transition is a method of
//! the stage it starts from and needs no "wrong state" branch.
//!
//! ```text
//!   QueuedJob ──start──> RunningJob ──finish─────> Job (Finished)
//!       │                    └───────expire──────> Job (Expired)
//!       ├──cancel────────────────────────────────> Job (Cancelled)
//!       └──drop_stale────────────────────────────> Job (Dropped)
//! ```
//!
//! # Invariants
//!
//! - The `state` inside a wrapped [`Job`] always agrees with the wrapper's own
//!   fields; only this module writes either.
//! - Every transition returns the [`Event`] of the change, built from the same
//!   time and reason that went into the new state.

use std::cmp::Reverse;

use super::super::event::Event;
use super::super::ids::{JobId, LeaseId};
use super::super::lane::Slot;
use super::super::lease::LeaseExpiry;
use super::super::time::Timestamp;
use super::{CancelReason, Job, JobEnd, JobSpec, JobState, Priority, WaiterExpiry};

/// A job waiting in the queue.
#[derive(Debug, Clone)]
pub(in crate::domain) struct QueuedJob {
    job: Job,
    queued_at: Timestamp,
    seen_at: Timestamp,
}

/// A job holding a slot.
#[derive(Debug, Clone)]
pub(in crate::domain) struct RunningJob {
    job: Job,
    queued_at: Timestamp,
    started_at: Timestamp,
    lease: LeaseId,
}

/// A job told apart by state, for assembling a queue from stored jobs.
#[derive(Debug)]
pub(in crate::domain) enum JobStage {
    /// The job is waiting.
    Queued(QueuedJob),
    /// The job is running.
    Running(RunningJob),
    /// The job was dropped from the queue; only the reason matters to a queue.
    Dropped { id: JobId, reason: WaiterExpiry },
    /// The job ended another way; a queue has nothing to do with it.
    Settled,
}

impl Job {
    /// Sorts a job into the stage its state names.
    pub(in crate::domain) fn into_stage(self) -> JobStage {
        match self.state {
            JobState::Queued { queued_at, seen_at } => JobStage::Queued(QueuedJob {
                job: self,
                queued_at,
                seen_at,
            }),
            JobState::Running {
                queued_at,
                started_at,
                lease,
            } => JobStage::Running(RunningJob {
                job: self,
                queued_at,
                started_at,
                lease,
            }),
            JobState::Dropped { reason, .. } => JobStage::Dropped {
                id: self.id,
                reason,
            },
            JobState::Finished { .. } | JobState::Cancelled { .. } | JobState::Expired { .. } => {
                JobStage::Settled
            }
        }
    }
}

impl QueuedJob {
    /// A new waiting job, with the event of its being queued.
    pub(in crate::domain) fn open(id: JobId, spec: JobSpec, now: Timestamp) -> (Self, Event) {
        let job = Job {
            id,
            spec,
            state: JobState::Queued {
                queued_at: now,
                seen_at: now,
            },
        };
        let queued = Self {
            job,
            queued_at: now,
            seen_at: now,
        };
        (queued, Event::JobQueued { job: id, at: now })
    }

    pub(in crate::domain) fn job(&self) -> &Job {
        &self.job
    }

    pub(in crate::domain) fn id(&self) -> JobId {
        self.job.id
    }

    /// The place in line: higher priority first, then earlier arrival.
    pub(in crate::domain) fn order_key(&self) -> (Reverse<Priority>, Timestamp) {
        (Reverse(self.job.priority()), self.queued_at)
    }

    /// Records that the requester showed it is still waiting. The time never
    /// moves backwards.
    pub(in crate::domain) fn seen(&mut self, now: Timestamp) {
        self.seen_at = self.seen_at.max(now);
        self.job.state = JobState::Queued {
            queued_at: self.queued_at,
            seen_at: self.seen_at,
        };
    }

    /// Starts the job on `lease`, which takes a slot of the kind `slot`.
    pub(in crate::domain) fn start(
        self,
        lease: LeaseId,
        now: Timestamp,
        slot: Slot,
    ) -> (RunningJob, Event) {
        let id = self.job.id;
        let mut job = self.job;
        job.state = JobState::Running {
            queued_at: self.queued_at,
            started_at: now,
            lease,
        };
        let running = RunningJob {
            job,
            queued_at: self.queued_at,
            started_at: now,
            lease,
        };
        (
            running,
            Event::LeaseGranted {
                job: id,
                at: now,
                slot,
            },
        )
    }

    /// The requester stopped waiting.
    pub(in crate::domain) fn cancel(self, now: Timestamp, reason: CancelReason) -> (Job, Event) {
        let id = self.job.id;
        let mut job = self.job;
        job.state = JobState::Cancelled {
            queued_at: self.queued_at,
            at: now,
            reason,
        };
        (
            job,
            Event::JobCancelled {
                job: id,
                at: now,
                reason,
            },
        )
    }

    /// The wait is removed from the queue.
    pub(in crate::domain) fn drop_stale(
        self,
        now: Timestamp,
        reason: WaiterExpiry,
    ) -> (Job, Event) {
        let id = self.job.id;
        let mut job = self.job;
        job.state = JobState::Dropped {
            queued_at: self.queued_at,
            at: now,
            reason,
        };
        (
            job,
            Event::WaiterDropped {
                job: id,
                at: now,
                reason,
            },
        )
    }
}

impl RunningJob {
    pub(in crate::domain) fn job(&self) -> &Job {
        &self.job
    }

    pub(in crate::domain) fn id(&self) -> JobId {
        self.job.id
    }

    pub(in crate::domain) fn lease(&self) -> LeaseId {
        self.lease
    }

    /// The job ended after running.
    pub(in crate::domain) fn finish(self, now: Timestamp, end: JobEnd) -> (Job, Event) {
        let id = self.job.id;
        let mut job = self.job;
        job.state = JobState::Finished {
            queued_at: self.queued_at,
            started_at: self.started_at,
            finished_at: now,
            end: end.clone(),
        };
        (
            job,
            Event::JobFinished {
                job: id,
                at: now,
                end,
            },
        )
    }

    /// The job's lease was taken away.
    pub(in crate::domain) fn expire(self, now: Timestamp, reason: LeaseExpiry) -> (Job, Event) {
        let id = self.job.id;
        let mut job = self.job;
        job.state = JobState::Expired {
            queued_at: self.queued_at,
            started_at: self.started_at,
            at: now,
            reason,
        };
        (
            job,
            Event::LeaseExpired {
                job: id,
                at: now,
                reason,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::job::{RunOutcome, SpawnFailure};
    use crate::domain::testkit::{at, job_id, lease_id, queued_job};

    #[test]
    fn opening_a_job_queues_it_and_returns_the_event_of_that() {
        let (queued, event) = queued_job(1, at(10));
        assert_eq!(
            queued.job().state(),
            &JobState::Queued {
                queued_at: at(10),
                seen_at: at(10)
            }
        );
        assert_eq!(
            event,
            Event::JobQueued {
                job: job_id(1),
                at: at(10)
            }
        );
    }

    #[test]
    fn starting_moves_to_running_with_the_lease_and_the_granted_event() {
        let (queued, _) = queued_job(1, at(10));
        let (running, event) = queued.clone().start(lease_id(9), at(25), Slot::Capacity);
        assert_eq!(
            running.job().state(),
            &JobState::Running {
                queued_at: at(10),
                started_at: at(25),
                lease: lease_id(9)
            }
        );
        assert_eq!(running.lease(), lease_id(9));
        assert_eq!(
            event,
            Event::LeaseGranted {
                job: job_id(1),
                at: at(25),
                slot: Slot::Capacity
            }
        );
        // A slot above the capacity is named in the event, and nowhere else.
        let (burst, event) = queued.start(lease_id(9), at(25), Slot::Burst);
        assert_eq!(burst.job().state(), running.job().state());
        assert_eq!(
            event,
            Event::LeaseGranted {
                job: job_id(1),
                at: at(25),
                slot: Slot::Burst
            }
        );
    }

    #[test]
    fn finishing_keeps_when_it_queued_and_started_and_records_how_it_ended() {
        let (queued, _) = queued_job(1, at(10));
        let (running, _) = queued.start(lease_id(9), at(25), Slot::Capacity);
        let end = JobEnd::Ran(RunOutcome::NotStarted(SpawnFailure::NotFound));
        let (job, event) = running.finish(at(40), end.clone());
        assert_eq!(
            job.state(),
            &JobState::Finished {
                queued_at: at(10),
                started_at: at(25),
                finished_at: at(40),
                end: end.clone()
            }
        );
        assert_eq!(
            event,
            Event::JobFinished {
                job: job_id(1),
                at: at(40),
                end
            }
        );
    }

    #[test]
    fn expiring_a_running_job_records_the_reason_and_the_expired_event() {
        let (queued, _) = queued_job(1, at(10));
        let (running, _) = queued.start(lease_id(9), at(25), Slot::Capacity);
        let (job, event) = running.expire(at(90), LeaseExpiry::HeartbeatOverdue);
        assert_eq!(
            job.state(),
            &JobState::Expired {
                queued_at: at(10),
                started_at: at(25),
                at: at(90),
                reason: LeaseExpiry::HeartbeatOverdue
            }
        );
        assert_eq!(
            event,
            Event::LeaseExpired {
                job: job_id(1),
                at: at(90),
                reason: LeaseExpiry::HeartbeatOverdue
            }
        );
    }

    #[test]
    fn cancelling_and_dropping_a_waiting_job_each_name_their_reason() {
        let (queued, _) = queued_job(1, at(10));
        let (cancelled, ev) = queued.clone().cancel(at(20), CancelReason::WaitTimeout);
        assert_eq!(
            cancelled.state(),
            &JobState::Cancelled {
                queued_at: at(10),
                at: at(20),
                reason: CancelReason::WaitTimeout
            }
        );
        assert!(matches!(
            ev,
            Event::JobCancelled {
                reason: CancelReason::WaitTimeout,
                ..
            }
        ));

        let (dropped, ev) = queued.drop_stale(at(30), WaiterExpiry::SeenStale);
        assert_eq!(
            dropped.state(),
            &JobState::Dropped {
                queued_at: at(10),
                at: at(30),
                reason: WaiterExpiry::SeenStale
            }
        );
        assert!(matches!(
            ev,
            Event::WaiterDropped {
                reason: WaiterExpiry::SeenStale,
                ..
            }
        ));
    }

    #[test]
    fn seen_moves_forward_only() {
        let (mut queued, _) = queued_job(1, at(10));
        queued.seen(at(50));
        queued.seen(at(20));
        assert_eq!(
            queued.job().state(),
            &JobState::Queued {
                queued_at: at(10),
                seen_at: at(50)
            }
        );
    }

    #[test]
    fn a_stored_job_is_sorted_into_the_stage_its_state_names() {
        let (queued, _) = queued_job(1, at(10));
        let (running, _) = queued_job(2, at(10))
            .0
            .start(lease_id(2), at(11), Slot::Capacity);
        let (dropped, _) = queued_job(3, at(10))
            .0
            .drop_stale(at(12), WaiterExpiry::OwnerGone);
        let (finished, _) = queued_job(4, at(10))
            .0
            .start(lease_id(4), at(11), Slot::Capacity)
            .0
            .finish(at(13), JobEnd::Released { result: None });

        assert!(matches!(
            queued.job().clone().into_stage(),
            JobStage::Queued(_)
        ));
        assert!(matches!(
            running.job().clone().into_stage(),
            JobStage::Running(_)
        ));
        assert!(matches!(
            dropped.into_stage(),
            JobStage::Dropped {
                reason: WaiterExpiry::OwnerGone,
                ..
            }
        ));
        assert!(matches!(finished.into_stage(), JobStage::Settled));
    }
}
