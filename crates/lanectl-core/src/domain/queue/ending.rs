//! Ending a lease, and the job it was granted to, in one step.
//!
//! A command's lease is ended by the run that holds it ([`Queue::finish_run`]);
//! a manual lease is ended by whoever holds it giving it back
//! ([`Queue::release`]). Each returns the finished job, the ended lease and the
//! event together.
//!
//! ```text
//!                    Command lease            Manual lease
//!   finish_run       Finished                 NotARun
//!   release          NotReleasable            Released
//!   lose_run         Lost (expired: owner gone)  NotHeld
//! ```
//!
//! # Invariants
//!
//! - Only a command's lease is finished by `finish_run`, and only a manual
//!   lease is given back by `release`. The kind is checked before anything
//!   changes: releasing a command's lease from outside would free a slot whose
//!   child is still running.
//! - The lease and its job end in the same call, so no caller can end one and
//!   forget the other.
//! - A lease that has already ended cannot end again; asking reports how it
//!   ended and changes nothing.

use super::{Held, Queue};
use crate::domain::event::Event;
use crate::domain::ids::LeaseId;
use crate::domain::job::{Job, JobEnd, RunOutcome, WorkKind};
use crate::domain::lease::{EndedLease, LeaseEnd, LeaseExpiry};
use crate::domain::queue::LeaseLookup;
use crate::domain::time::Timestamp;

/// The result of finishing a run's lease.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "a decision is built once and matched at once; boxing would add an allocation to every finish for no gain"
)]
pub enum FinishDecision {
    /// The run's job and lease ended.
    Finished {
        /// The job, now finished.
        job: Job,
        /// The lease, now ended as `Finished`.
        lease: EndedLease,
        /// The `JobFinished` event.
        event: Event,
    },
    /// The lease was already over, so nothing changed; this is how it ended.
    LeaseGone(LeaseEnd),
    /// The lease is a manual one, active or ended; a run does not end it, so
    /// nothing changed.
    NotARun,
    /// No lease of this id is known.
    NotFound,
}

/// The result of giving a manual lease back.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "a decision is built once and matched at once; boxing would add an allocation to every release for no gain"
)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ReleaseDecision {
    /// The lease was given back.
    Released {
        /// The job, now finished.
        job: Job,
        /// The lease, now ended as `Released`.
        lease: EndedLease,
        /// The `JobFinished` event.
        event: Event,
    },
    /// The lease was already given back.
    AlreadyReleased,
    /// The lease had already expired, for this reason.
    AlreadyExpired(LeaseExpiry),
    /// The lease belongs to a command lanectl runs; only the run ends it.
    NotReleasable,
    /// No lease of this id is known.
    NotFound,
}

/// The result of taking a run's lease away because its holder is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "a decision is built once and matched at once; boxing would add an allocation for no gain"
)]
pub enum LoseDecision {
    /// The lease and its job ended as expired.
    Lost {
        /// The job, now expired.
        job: Job,
        /// The lease, now ended as `Expired(OwnerGone)`.
        lease: EndedLease,
        /// The `LeaseExpired` event.
        event: Event,
    },
    /// No active lease of a command has this id; nothing changed.
    NotHeld,
}

impl Queue {
    /// Ends the lease of a command that lanectl ran, and its job, with the
    /// outcome of the run.
    pub fn finish_run(
        &mut self,
        lease_id: LeaseId,
        now: Timestamp,
        outcome: RunOutcome,
    ) -> FinishDecision {
        if let Some(held) = self.take_held(lease_id, WorkKind::Command) {
            let (job, event) = held.job.finish(now, JobEnd::Ran(outcome));
            let lease = held.lease.finish(now);
            self.ended.push(lease.clone());
            return FinishDecision::Finished { job, lease, event };
        }
        match self.find_lease(lease_id) {
            LeaseLookup::Ended(ended) if ended.kind() == WorkKind::Command => {
                FinishDecision::LeaseGone(ended.end())
            }
            LeaseLookup::Ended(_) | LeaseLookup::Active(_) => FinishDecision::NotARun,
            LeaseLookup::NotFound => FinishDecision::NotFound,
        }
    }

    /// Gives a manual lease back, ending it and its job with the holder's
    /// `result`.
    ///
    /// The kind of work is looked at first: a command's lease is never
    /// releasable, whether it is active, finished or expired.
    pub fn release(
        &mut self,
        lease_id: LeaseId,
        now: Timestamp,
        result: Option<String>,
    ) -> ReleaseDecision {
        if let Some(held) = self.take_held(lease_id, WorkKind::Manual) {
            let (job, event) = held.job.finish(now, JobEnd::Released { result });
            let lease = held.lease.release(now);
            self.ended.push(lease.clone());
            return ReleaseDecision::Released { job, lease, event };
        }
        match self.find_lease(lease_id) {
            LeaseLookup::Active(_) => ReleaseDecision::NotReleasable,
            LeaseLookup::Ended(ended) => match (ended.kind(), ended.end()) {
                (WorkKind::Manual, LeaseEnd::Released) => ReleaseDecision::AlreadyReleased,
                (WorkKind::Manual, LeaseEnd::Expired(reason)) => {
                    ReleaseDecision::AlreadyExpired(reason)
                }
                // `Finished` is how a command's lease ends, so it is never
                // releasable whatever the kind recorded.
                (WorkKind::Command, _) | (WorkKind::Manual, LeaseEnd::Finished) => {
                    ReleaseDecision::NotReleasable
                }
            },
            LeaseLookup::NotFound => ReleaseDecision::NotFound,
        }
    }

    /// Takes the lease of a command away from a holder that is gone, as a reap
    /// takes the lease of a dead holder: the lease and its job end as expired
    /// with [`LeaseExpiry::OwnerGone`]. The daemon calls it when the connection
    /// of the `run` that holds the lease closes before the run said how it
    /// ended. Only an active lease of a command is taken: a manual lease ends by
    /// `release` or at its heartbeat deadline, and a lease that has ended stays
    /// as it ended.
    pub fn lose_run(&mut self, lease_id: LeaseId, now: Timestamp) -> LoseDecision {
        let Some(held) = self.take_held(lease_id, WorkKind::Command) else {
            return LoseDecision::NotHeld;
        };
        let reason = LeaseExpiry::OwnerGone;
        let lease = held.lease.expire(now, reason);
        let (job, event) = held.job.expire(now, reason);
        self.ended.push(lease.clone());
        LoseDecision::Lost { job, lease, event }
    }

    /// Takes the active lease of this id and kind out of the queue, with its
    /// job. Nothing is taken when the id is unknown or the kind differs.
    fn take_held(&mut self, id: LeaseId, kind: WorkKind) -> Option<Held> {
        let position = self
            .held
            .iter()
            .position(|held| held.lease.id() == id && held.lease.kind() == kind)?;
        Some(self.held.remove(position))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::job::{ChildExit, JobState, Priority, SpawnFailure};
    use crate::domain::owner::Evidence;
    use crate::domain::testkit::{
        at, enqueue_job, expire_holder, grant_as, grant_manual, grant_manual_as, grant_next,
        job_id, lease_id, owner_with, pid, queue_of, secs,
    };

    fn queue() -> Queue {
        queue_of(&[("local", &[("build", 4)])])
    }

    fn exit(code: i32) -> RunOutcome {
        RunOutcome::Completed(ChildExit::Exited(code))
    }

    /// Queues job `n` at 1 s and grants it a slot at 2 s.
    fn started(queue: &mut Queue, n: u8) -> Event {
        enqueue_job(queue, n, Priority::default(), "build", at(1));
        grant_next(queue, n, at(2))
    }

    #[test]
    fn finish_run_returns_the_finished_job_the_ended_lease_and_the_event_together() {
        let mut queue = queue();
        started(&mut queue, 1);
        let FinishDecision::Finished { job, lease, event } =
            queue.finish_run(lease_id(1), at(9), exit(3))
        else {
            panic!("the run's lease is active");
        };
        assert_eq!(
            job.state(),
            &JobState::Finished {
                queued_at: at(1),
                started_at: at(2),
                finished_at: at(9),
                end: JobEnd::Ran(exit(3))
            }
        );
        assert_eq!(lease.end(), LeaseEnd::Finished);
        assert_eq!(lease.ended_at(), at(9));
        assert_eq!(
            event,
            Event::JobFinished {
                job: job_id(1),
                at: at(9),
                end: JobEnd::Ran(exit(3))
            }
        );
        assert_eq!(queue.active_leases().count(), 0);
    }

    #[test]
    fn lose_run_expires_a_command_lease_and_its_job_as_owner_gone_once() {
        let mut queue = queue();
        started(&mut queue, 1);
        let LoseDecision::Lost { job, lease, event } = queue.lose_run(lease_id(1), at(9)) else {
            panic!("the run's lease is active");
        };
        assert!(matches!(
            job.state(),
            JobState::Expired {
                reason: LeaseExpiry::OwnerGone,
                ..
            }
        ));
        assert_eq!(lease.end(), LeaseEnd::Expired(LeaseExpiry::OwnerGone));
        assert!(matches!(event, Event::LeaseExpired { .. }));
        assert_eq!(queue.active_leases().count(), 0);
        assert_eq!(queue.lose_run(lease_id(1), at(10)), LoseDecision::NotHeld);
    }

    #[test]
    fn lose_run_leaves_a_manual_lease_alone() {
        let mut queue = queue();
        grant_manual(&mut queue, 1, at(1));
        assert_eq!(queue.lose_run(lease_id(1), at(9)), LoseDecision::NotHeld);
        assert_eq!(queue.active_leases().count(), 1);
    }

    #[test]
    fn finish_run_records_a_failed_start_apart_from_an_exit() {
        let mut queue = queue();
        started(&mut queue, 1);
        let outcome = RunOutcome::NotStarted(SpawnFailure::NotFound);
        let FinishDecision::Finished { job, .. } = queue.finish_run(lease_id(1), at(3), outcome)
        else {
            panic!("the run's lease is active");
        };
        assert!(matches!(
            job.state(),
            JobState::Finished {
                end: JobEnd::Ran(RunOutcome::NotStarted(SpawnFailure::NotFound)),
                ..
            }
        ));
    }

    #[test]
    fn finish_run_on_a_lease_that_already_ended_is_lease_gone_and_changes_nothing() {
        let mut queue = queue();
        started(&mut queue, 1);
        let _ = queue.finish_run(lease_id(1), at(3), exit(0));
        assert_eq!(
            queue.finish_run(lease_id(1), at(4), exit(1)),
            FinishDecision::LeaseGone(LeaseEnd::Finished)
        );

        let holder = pid(1, 10);
        grant_as(
            &mut queue,
            2,
            owner_with("o", Evidence::process(holder)),
            at(5),
        );
        expire_holder(&mut queue, holder, 6);
        assert_eq!(
            queue.finish_run(lease_id(2), at(7), exit(0)),
            FinishDecision::LeaseGone(LeaseEnd::Expired(LeaseExpiry::OwnerGone))
        );
    }

    #[test]
    fn finish_run_does_not_end_a_manual_lease_and_an_unknown_id_is_not_found() {
        let mut queue = queue();
        grant_manual(&mut queue, 1, at(2));
        assert_eq!(
            queue.finish_run(lease_id(1), at(3), exit(0)),
            FinishDecision::NotARun
        );
        assert_eq!(
            queue.finish_run(lease_id(9), at(3), exit(0)),
            FinishDecision::NotFound
        );
        assert_eq!(queue.active_leases().count(), 1);
    }

    #[test]
    fn release_gives_a_manual_lease_back_with_the_job_the_lease_and_the_event() {
        let mut queue = queue();
        grant_manual(&mut queue, 1, at(2));
        let ReleaseDecision::Released { job, lease, event } =
            queue.release(lease_id(1), at(8), Some("ok".into()))
        else {
            panic!("the manual lease is active");
        };
        let end = JobEnd::Released {
            result: Some("ok".into()),
        };
        assert_eq!(
            job.state(),
            &JobState::Finished {
                queued_at: at(2),
                started_at: at(2),
                finished_at: at(8),
                end: end.clone()
            }
        );
        assert_eq!(lease.end(), LeaseEnd::Released);
        assert_eq!(
            event,
            Event::JobFinished {
                job: job_id(1),
                at: at(8),
                end
            }
        );
        assert_eq!(queue.active_leases().count(), 0);
    }

    #[test]
    fn release_results_for_every_state_of_a_manual_lease() {
        let holder = pid(1, 10);
        let mut queue = queue();
        grant_manual(&mut queue, 1, at(1));
        grant_manual(&mut queue, 2, at(1));
        let _ = queue.release(lease_id(1), at(2), None);
        assert_eq!(
            queue.release(lease_id(1), at(3), None),
            ReleaseDecision::AlreadyReleased
        );

        grant_manual_as(
            &mut queue,
            3,
            owner_with("o", Evidence::process(holder)),
            at(4),
        );
        expire_holder(&mut queue, holder, 5);
        assert_eq!(
            queue.release(lease_id(3), at(6), None),
            ReleaseDecision::AlreadyExpired(LeaseExpiry::OwnerGone)
        );
        assert_eq!(
            queue.release(lease_id(99), at(6), None),
            ReleaseDecision::NotFound
        );
        assert!(matches!(
            queue.release(lease_id(2), at(7), None),
            ReleaseDecision::Released { .. }
        ));
    }

    #[test]
    fn a_command_lease_is_not_releasable_active_finished_or_expired() {
        let holder = pid(1, 10);
        let mut queue = queue();
        started(&mut queue, 1);
        assert_eq!(
            queue.release(lease_id(1), at(2), None),
            ReleaseDecision::NotReleasable
        );
        assert_eq!(
            queue.active_leases().count(),
            1,
            "a refused release frees nothing"
        );

        let _ = queue.finish_run(lease_id(1), at(3), exit(0));
        assert_eq!(
            queue.release(lease_id(1), at(4), None),
            ReleaseDecision::NotReleasable
        );

        grant_as(
            &mut queue,
            2,
            owner_with("o", Evidence::process(holder)),
            at(5),
        );
        expire_holder(&mut queue, holder, 6);
        assert_eq!(
            queue.release(lease_id(2), at(7), None),
            ReleaseDecision::NotReleasable
        );
    }

    #[test]
    fn the_events_of_a_job_give_the_time_it_waited_and_the_time_it_ran() {
        let mut queue = queue();
        let queued = enqueue_job(&mut queue, 1, Priority::default(), "build", at(10));
        let granted = grant_next(&mut queue, 1, at(25));
        let FinishDecision::Finished {
            event: finished, ..
        } = queue.finish_run(lease_id(1), at(100), exit(0))
        else {
            panic!("the run's lease is active");
        };
        let waited = granted.at().since(queued.at());
        let ran = finished.at().since(granted.at());
        assert_eq!(waited, secs(15));
        assert_eq!(ran, secs(75));
    }
}
