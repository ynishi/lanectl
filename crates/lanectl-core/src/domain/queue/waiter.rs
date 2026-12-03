//! A job in the line, and the only ways to move it out of the line.
//!
//! [`Queue::enqueue`] puts a job in the line and hands back a [`Waiter`], a
//! handle to that one waiting job that borrows the whole queue exclusively.
//! The handle is how a caller proves the job is waiting: it can only be made
//! from the queue's own line, and it cannot outlive the next change to the
//! queue, so "this job is in the line" is never a fact that went stale between
//! two transactions.
//!
//! ```text
//!   enqueue ───────────────> Waiter ──try_grant──> Granted    (the slot is taken)
//!   keep_waiting(job id) ──> Waiter ──try_grant──> Waiting    (a new Waiter; try again)
//!        │                     └─────cancel──────> Cancelled
//!        ├────────────────> Dropped(reason)        (another process removed the wait)
//!        └────────────────> NotFound
//! ```
//!
//! # Invariants
//!
//! - [`Waiter::try_grant`] is the only way to take a slot. It asks
//!   [`Queue::place`] and grants only when the answer is `Open` or `Burst`,
//!   so no grant bypasses the capacity rule or the burst gate. The
//!   `LeaseGranted` event says which of the two it was
//!   ([`Slot`](crate::domain::lane::Slot)).
//! - Every way out of the line returns the job's new state and its event
//!   together.
//! - A wait that another process dropped stays reported as `Dropped`; it is
//!   never overwritten by a later cancel.

use super::{Held, Placement, Queue, WaitReason};
use crate::domain::event::Event;
use crate::domain::ids::{JobId, LeaseId};
use crate::domain::job::{CancelReason, Job, JobSpec, QueuedJob, WaiterExpiry};
use crate::domain::lane::Slot;
use crate::domain::lease::{ActiveLease, LeaseTerms};
use crate::domain::owner::Owner;
use crate::domain::time::Timestamp;

/// A handle to one waiting job of a queue. It holds the queue exclusively.
#[derive(Debug)]
pub struct Waiter<'q> {
    queue: &'q mut Queue,
    entry: QueuedJob,
}

/// The result of putting a job in the line.
#[derive(Debug)]
pub struct Enqueued<'q> {
    /// The handle to the job just queued.
    pub waiter: Waiter<'q>,
    /// The new job, in the queued state.
    pub job: Job,
    /// The `JobQueued` event.
    pub event: Event,
}

/// The result of asking for a slot.
#[derive(Debug)]
pub enum GrantDecision<'q> {
    /// The job got a slot.
    Granted {
        /// The job, now running.
        job: Job,
        /// The new lease.
        lease: ActiveLease,
        /// The `LeaseGranted` event.
        event: Event,
    },
    /// The job has no slot yet. It is still in the line.
    Waiting {
        /// The handle to the same job, to try again or to cancel.
        waiter: Waiter<'q>,
        /// How many jobs it competes with are ahead of it.
        ahead: usize,
        /// Why it has no slot.
        reason: WaitReason,
    },
}

/// The result of looking for one's own wait in the line.
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "a lookup is made once per poll and matched at once; boxing the handle would add an allocation to every poll for no gain"
)]
pub enum WaiterLookup<'q> {
    /// The job is waiting; its `seen_at` was moved forward.
    Queued(Waiter<'q>),
    /// The wait was removed from the line by someone else.
    Dropped(WaiterExpiry),
    /// The queue holds no such waiting job.
    NotFound,
}

/// The result of giving up a wait.
#[derive(Debug)]
pub struct Cancelled {
    /// The job, now cancelled.
    pub job: Job,
    /// The `JobCancelled` event.
    pub event: Event,
}

impl Queue {
    /// Puts a new job in the line, in priority order and, among equals, after
    /// the jobs already waiting. This is the only way a job is created.
    ///
    /// `job_id` must not be the id of a job the queue already knows.
    pub fn enqueue(&mut self, spec: JobSpec, job_id: JobId, now: Timestamp) -> Enqueued<'_> {
        let (entry, event) = QueuedJob::open(job_id, spec, now);
        let job = entry.job().clone();
        let key = entry.order_key();
        let at = self
            .waiting
            .partition_point(|queued| queued.order_key() <= key);
        self.waiting.insert(at, entry.clone());
        Enqueued {
            waiter: Waiter { queue: self, entry },
            job,
            event,
        }
    }

    /// Finds the caller's own wait and records that it is still waiting.
    ///
    /// A wait that another process dropped is reported as `Dropped` with the
    /// reason; a job the queue does not hold waiting is `NotFound`.
    pub fn keep_waiting(&mut self, job_id: JobId, now: Timestamp) -> WaiterLookup<'_> {
        let found = self
            .waiting
            .iter_mut()
            .find(|queued| queued.id() == job_id)
            .map(|queued| {
                queued.seen(now);
                queued.clone()
            });
        if let Some(entry) = found {
            return WaiterLookup::Queued(Waiter { queue: self, entry });
        }
        match self.dropped.iter().find(|(id, _)| *id == job_id) {
            Some((_, reason)) => WaiterLookup::Dropped(*reason),
            None => WaiterLookup::NotFound,
        }
    }
}

impl<'q> Waiter<'q> {
    /// The waiting job, as it stands.
    pub fn job(&self) -> &Job {
        self.entry.job()
    }

    /// Takes a slot if one is free for this job, else says why not.
    ///
    /// The slot is the one the queue's placement rule names (see
    /// [`Queue::waiting`], which shows the same answer at the same `now`). On a
    /// grant the job leaves the line, becomes running, and gets a lease held by
    /// `holder` under `terms`.
    pub fn try_grant(
        self,
        lease_id: LeaseId,
        now: Timestamp,
        holder: Owner,
        terms: LeaseTerms,
    ) -> GrantDecision<'q> {
        let (lane, slot) = match self.queue.place(&self.entry, now) {
            Placement::Open { lane } => (lane, Slot::Capacity),
            Placement::Burst { lane } => (lane, Slot::Burst),
            Placement::Waiting { ahead, reason } => {
                return GrantDecision::Waiting {
                    waiter: self,
                    ahead,
                    reason,
                };
            }
        };
        let Self { queue, entry } = self;
        let id = entry.id();
        queue.waiting.retain(|queued| queued.id() != id);
        if slot == Slot::Burst {
            queue.burst = queue.burst.after_burst(now);
        }
        let lease = ActiveLease::grant(lease_id, entry.job(), lane, holder, now, terms);
        let (running, event) = entry.start(lease_id, now, slot);
        let job = running.job().clone();
        queue.held.push(Held {
            lease: lease.clone(),
            job: running,
        });
        GrantDecision::Granted { job, lease, event }
    }

    /// Gives up the wait: the job leaves the line, cancelled for `reason`.
    pub fn cancel(self, now: Timestamp, reason: CancelReason) -> Cancelled {
        let Self { queue, entry } = self;
        let id = entry.id();
        queue.waiting.retain(|queued| queued.id() != id);
        let (job, event) = entry.cancel(now, reason);
        Cancelled { job, event }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::job::{JobState, Priority};
    use crate::domain::testkit::{
        at, class, dropped_job, enqueue_job, job_id, lease_id, owner_named, queue_of,
        queue_with_jobs, spec_with, terms,
    };

    #[test]
    fn enqueue_returns_the_queued_job_with_a_job_queued_event() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        let queued = queue.enqueue(spec_with(Priority::default(), "build"), job_id(1), at(7));
        assert_eq!(
            queued.job.state(),
            &JobState::Queued {
                queued_at: at(7),
                seen_at: at(7)
            }
        );
        assert_eq!(
            queued.event,
            Event::JobQueued {
                job: job_id(1),
                at: at(7)
            }
        );
        assert_eq!(queued.waiter.job().id(), job_id(1));
    }

    #[test]
    fn a_job_that_is_enqueued_shows_in_the_waiting_list() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        enqueue_job(&mut queue, 1, Priority::default(), "build", at(1));
        let listed: Vec<_> = queue
            .waiting(at(2))
            .into_iter()
            .map(|(j, _)| j.id())
            .collect();
        assert_eq!(listed, vec![job_id(1)]);
    }

    #[test]
    fn try_grant_with_a_free_slot_returns_the_running_job_the_lease_and_the_event() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        let queued = queue.enqueue(spec_with(Priority::default(), "build"), job_id(1), at(1));
        let decision =
            queued
                .waiter
                .try_grant(lease_id(5), at(4), owner_named("holder"), terms(60));
        let GrantDecision::Granted { job, lease, event } = decision else {
            panic!("expected a grant, got {decision:?}");
        };
        assert_eq!(
            job.state(),
            &JobState::Running {
                queued_at: at(1),
                started_at: at(4),
                lease: lease_id(5)
            }
        );
        assert_eq!(lease.id(), lease_id(5));
        assert_eq!(lease.job(), job_id(1));
        assert_eq!(lease.lane().as_str(), "local");
        assert_eq!(lease.class(), &class("build"));
        assert_eq!(lease.holder().name().as_str(), "holder");
        assert_eq!(lease.terms(), terms(60));
        assert_eq!(
            event,
            Event::LeaseGranted {
                job: job_id(1),
                at: at(4),
                slot: Slot::Capacity
            }
        );
        // The job left the line and the lease holds the slot.
        assert!(queue.waiting(at(4)).is_empty());
        assert_eq!(queue.active_leases().count(), 1);
    }

    #[test]
    fn try_grant_through_an_open_burst_gate_marks_the_grant_as_a_burst() {
        use crate::domain::lane::Capacity;
        use crate::domain::queue::{BurstGate, Headroom};
        let local = crate::domain::testkit::lane("local", &[("build", 1)], true)
            .with_bursts([(class("build"), Capacity::new(3).unwrap())])
            .unwrap();
        let gate = BurstGate::new(Headroom::Open, None, crate::domain::testkit::secs(60));
        let mut queue = crate::domain::testkit::queue_with(vec![local]).with_burst(gate);
        enqueue_job(&mut queue, 1, Priority::default(), "build", at(1));
        crate::domain::testkit::grant_next(&mut queue, 1, at(2));
        let queued = queue.enqueue(spec_with(Priority::default(), "build"), job_id(2), at(3));
        let decision = queued
            .waiter
            .try_grant(lease_id(2), at(4), owner_named("o"), terms(60));
        let GrantDecision::Granted { lease, event, .. } = decision else {
            panic!("expected a burst grant, got {decision:?}");
        };
        assert_eq!(lease.lane().as_str(), "local");
        assert_eq!(
            event,
            Event::LeaseGranted {
                job: job_id(2),
                at: at(4),
                slot: Slot::Burst
            }
        );
        assert_eq!(queue.active_leases().count(), 2);
        // The same queue gives no second slot above the capacity before
        // `burst_settle` has passed, though the ceiling has room for one.
        enqueue_job(&mut queue, 3, Priority::default(), "build", at(5));
        let placed: Vec<_> = queue.waiting(at(30)).into_iter().map(|(_, p)| p).collect();
        assert_eq!(
            placed,
            vec![Placement::Waiting {
                ahead: 0,
                reason: WaitReason::BurstSettling { until: at(64) }
            }]
        );
        let placed: Vec<_> = queue.waiting(at(64)).into_iter().map(|(_, p)| p).collect();
        assert!(matches!(placed.as_slice(), [Placement::Burst { .. }]));
    }

    #[test]
    fn try_grant_with_no_free_slot_returns_no_lease_and_keeps_the_job_waiting() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        enqueue_job(&mut queue, 1, Priority::default(), "build", at(1));
        crate::domain::testkit::grant_next(&mut queue, 1, at(2));
        let queued = queue.enqueue(spec_with(Priority::default(), "build"), job_id(2), at(3));
        let decision = queued
            .waiter
            .try_grant(lease_id(2), at(4), owner_named("late"), terms(60));
        let GrantDecision::Waiting {
            waiter,
            ahead,
            reason,
        } = decision
        else {
            panic!("expected to keep waiting, got {decision:?}");
        };
        assert_eq!(waiter.job().id(), job_id(2));
        assert_eq!(ahead, 0);
        assert!(matches!(reason, WaitReason::NoFreeSlot { .. }));
        // Still one lease only; the capacity was not exceeded.
        assert_eq!(queue.active_leases().count(), 1);
        assert_eq!(queue.waiting(at(4)).len(), 1);
    }

    #[test]
    fn try_grant_never_exceeds_the_capacity_however_many_ask() {
        let mut queue = queue_of(&[("local", &[("build", 2)])]);
        for n in 1..=5_u8 {
            let queued = queue.enqueue(
                spec_with(Priority::default(), "build"),
                job_id(n),
                at(i64::from(n)),
            );
            let _ = queued
                .waiter
                .try_grant(lease_id(n), at(10), owner_named("o"), terms(60));
        }
        assert_eq!(queue.active_leases().count(), 2);
        assert_eq!(queue.waiting(at(10)).len(), 3);
    }

    #[test]
    fn a_job_behind_others_is_not_granted_even_though_a_slot_is_free() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        enqueue_job(&mut queue, 1, Priority::new(5), "build", at(1));
        // Job 2 (lower priority) is behind job 1, which has not taken the slot yet.
        let low = queue.enqueue(spec_with(Priority::new(0), "build"), job_id(2), at(2));
        let decision = low
            .waiter
            .try_grant(lease_id(2), at(3), owner_named("o"), terms(60));
        let GrantDecision::Waiting { ahead, reason, .. } = decision else {
            panic!("a job behind another must wait, got {decision:?}");
        };
        assert_eq!((ahead, reason), (1, WaitReason::BehindOthers));
        assert_eq!(queue.active_leases().count(), 0);
    }

    #[test]
    fn keep_waiting_moves_seen_at_forward_for_a_job_in_the_line() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        enqueue_job(&mut queue, 1, Priority::default(), "build", at(1));
        let WaiterLookup::Queued(waiter) = queue.keep_waiting(job_id(1), at(20)) else {
            panic!("the job is waiting");
        };
        assert_eq!(
            waiter.job().state(),
            &JobState::Queued {
                queued_at: at(1),
                seen_at: at(20)
            }
        );
        // The line itself was updated, not only the handle.
        let (listed, _) = queue.waiting(at(20)).remove(0);
        assert_eq!(
            listed.state(),
            &JobState::Queued {
                queued_at: at(1),
                seen_at: at(20)
            }
        );
    }

    #[test]
    fn keep_waiting_reports_a_dropped_wait_and_an_unknown_id() {
        let mut queue = queue_with_jobs(
            &[("local", &[("build", 1)])],
            vec![dropped_job(8, WaiterExpiry::SeenStale)],
        );
        assert!(matches!(
            queue.keep_waiting(job_id(8), at(5)),
            WaiterLookup::Dropped(WaiterExpiry::SeenStale)
        ));
        assert!(matches!(
            queue.keep_waiting(job_id(9), at(5)),
            WaiterLookup::NotFound
        ));
    }

    #[test]
    fn cancel_removes_the_job_and_returns_it_cancelled_with_the_event() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        let queued = queue.enqueue(spec_with(Priority::default(), "build"), job_id(1), at(1));
        let cancelled = queued.waiter.cancel(at(9), CancelReason::NoWait);
        assert_eq!(
            cancelled.job.state(),
            &JobState::Cancelled {
                queued_at: at(1),
                at: at(9),
                reason: CancelReason::NoWait
            }
        );
        assert_eq!(
            cancelled.event,
            Event::JobCancelled {
                job: job_id(1),
                at: at(9),
                reason: CancelReason::NoWait
            }
        );
        assert!(queue.waiting(at(9)).is_empty());
        assert!(matches!(
            queue.keep_waiting(job_id(1), at(10)),
            WaiterLookup::NotFound
        ));
    }
}
