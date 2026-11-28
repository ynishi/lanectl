//! Taking back the slots and places of owners that are lost.
//!
//! [`Queue::reap`] decides which leases and which waiting jobs to remove and
//! removes them from the queue in the same call, returning the new job, lease
//! and event values for the caller to store. There is no "plan" to apply later:
//! a decision carried into another transaction could describe a queue that has
//! since changed.
//!
//! ```text
//!   observations ──┐
//!   now, timing ───┴─> for each active lease:  holder.assess ─> ActiveLease::liveness
//!                                  Expired ──> lease ended, job Expired, LeaseExpired
//!                      for each waiting job:   owner.assess  ─> Job::waiter_liveness
//!                                  Expired ──> job Dropped, WaiterDropped
//!                      for each hold:          holder.assess ─> Cleaning::liveness
//!                                  Expired ──> hold ended
//! ```
//!
//! # Invariants
//!
//! - A lease, a wait or a hold is removed only on the verdict of
//!   [`ActiveLease::liveness`](crate::domain::lease::ActiveLease::liveness),
//!   [`Job::waiter_liveness`](crate::domain::job::Job::waiter_liveness) or
//!   [`Cleaning::liveness`](crate::domain::queue::Cleaning::liveness). This
//!   module does not look at an owner's evidence itself.
//! - What is decided for leases and for waits does not depend on the holds: a
//!   hold is judged after them and changes nothing about them.
//! - For each lease removed, the expired job, the ended lease and the
//!   `LeaseExpired` event come back together; for each wait removed, the
//!   dropped job and the `WaiterDropped` event do.
//! - Reaping twice in a row removes nothing the second time.
//! - A process missing from `observations` was not looked at, which is not the
//!   same as dead: its owner is judged on the deadline alone.

use std::collections::HashMap;

use super::Queue;
use super::cleaning::{Cleaning, CleaningExpiry, CleaningLiveness};
use crate::domain::event::Event;
use crate::domain::job::{Job, WaiterExpiry, WaiterLiveness};
use crate::domain::lease::{ActiveLease, EndedLease, LeaseExpiry, Liveness};
use crate::domain::owner::{OwnerObservation, ProcessIdentity};
use crate::domain::time::{Span, Timestamp};

/// The time limits [`Queue::reap`] applies. A lease's own limit is in its
/// [`LeaseTerms`](crate::domain::lease::LeaseTerms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReapTiming {
    waiter_stale_after: Span,
}

impl ReapTiming {
    /// Timing under which a waiting job whose requester has not shown it is
    /// still waiting for `waiter_stale_after` is removed.
    pub const fn new(waiter_stale_after: Span) -> Self {
        Self { waiter_stale_after }
    }

    /// How long a wait may go unseen.
    pub const fn waiter_stale_after(&self) -> Span {
        self.waiter_stale_after
    }
}

/// What a reap removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reaped {
    /// The leases that were taken away, as they were, with the reason. For
    /// showing; the stored values are in `leases`.
    pub expired: Vec<(ActiveLease, LeaseExpiry)>,
    /// The waiting jobs that were removed, as they were, with the reason. For
    /// showing; the stored values are in `jobs`.
    pub dropped: Vec<(Job, WaiterExpiry)>,
    /// The jobs moved to `Expired` or `Dropped`.
    pub jobs: Vec<Job>,
    /// The leases ended as `Expired`.
    pub leases: Vec<EndedLease>,
    /// The `LeaseExpired` and `WaiterDropped` events.
    pub events: Vec<Event>,
    /// The holds that were ended, as they were, with the reason. The caller
    /// removes them from its store.
    pub cleanings: Vec<(Cleaning, CleaningExpiry)>,
}

impl Queue {
    /// Removes the leases and the waits whose owners are lost, and returns what
    /// was removed.
    ///
    /// `observations` holds what looking at each process found; see
    /// [`Queue::owners_to_observe`] for which processes to look at. The queue
    /// itself becomes the queue after the removal.
    pub fn reap(
        &mut self,
        now: Timestamp,
        observations: &HashMap<ProcessIdentity, OwnerObservation>,
        timing: ReapTiming,
    ) -> Reaped {
        let mut reaped = Reaped {
            expired: Vec::new(),
            dropped: Vec::new(),
            jobs: Vec::new(),
            leases: Vec::new(),
            events: Vec::new(),
            cleanings: Vec::new(),
        };

        for held in std::mem::take(&mut self.held) {
            let state = held.lease.holder().assess(observations);
            match held.lease.liveness(now, state) {
                Liveness::Alive => self.held.push(held),
                Liveness::Expired(reason) => {
                    reaped.expired.push((held.lease.clone(), reason));
                    let ended = held.lease.expire(now, reason);
                    let (job, event) = held.job.expire(now, reason);
                    self.ended.push(ended.clone());
                    reaped.leases.push(ended);
                    reaped.jobs.push(job);
                    reaped.events.push(event);
                }
            }
        }

        for entry in std::mem::take(&mut self.waiting) {
            let state = entry.job().owner().assess(observations);
            match entry
                .job()
                .waiter_liveness(now, state, timing.waiter_stale_after)
            {
                WaiterLiveness::Alive => self.waiting.push(entry),
                WaiterLiveness::Expired(reason) => {
                    reaped.dropped.push((entry.job().clone(), reason));
                    let (job, event) = entry.drop_stale(now, reason);
                    self.dropped.push((job.id(), reason));
                    reaped.jobs.push(job);
                    reaped.events.push(event);
                }
            }
        }

        for cleaning in std::mem::take(&mut self.cleanings) {
            let state = cleaning.holder().assess(observations);
            match cleaning.liveness(state, now) {
                CleaningLiveness::Alive => self.cleanings.push(cleaning),
                CleaningLiveness::Expired(reason) => reaped.cleanings.push((cleaning, reason)),
            }
        }
        reaped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::job::{JobState, Priority};
    use crate::domain::owner::{Evidence, Owner};
    use crate::domain::queue::{Placement, WaiterLookup};
    use crate::domain::testkit::{
        at, enqueue_job_as, grant_as, job_id, lease_id, owner_with, pid, queue_of, secs,
    };

    const TIMING: ReapTiming = ReapTiming::new(Span::from_secs(30));

    fn mortal(name_: &str, process: ProcessIdentity) -> Owner {
        owner_with(name_, Evidence::process(process))
    }

    fn only(
        p: ProcessIdentity,
        seen: OwnerObservation,
    ) -> HashMap<ProcessIdentity, OwnerObservation> {
        HashMap::from([(p, seen)])
    }

    #[test]
    fn a_lease_whose_holder_is_gone_comes_back_as_an_expired_job_an_ended_lease_and_an_event() {
        let holder = pid(1, 10);
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        grant_as(&mut queue, 1, mortal("dead", holder), at(0));

        let reaped = queue.reap(at(5), &only(holder, OwnerObservation::Absent), TIMING);

        assert_eq!(reaped.expired.len(), 1);
        assert_eq!(reaped.expired[0].0.id(), lease_id(1));
        assert_eq!(reaped.expired[0].1, LeaseExpiry::OwnerGone);
        assert_eq!(reaped.jobs.len(), 1);
        assert_eq!(
            reaped.jobs[0].state(),
            &JobState::Expired {
                queued_at: at(0),
                started_at: at(0),
                at: at(5),
                reason: LeaseExpiry::OwnerGone
            }
        );
        assert_eq!(reaped.leases.len(), 1);
        assert_eq!(
            reaped.leases[0].end(),
            crate::domain::lease::LeaseEnd::Expired(LeaseExpiry::OwnerGone)
        );
        assert_eq!(reaped.leases[0].ended_at(), at(5));
        assert_eq!(
            reaped.events,
            vec![Event::LeaseExpired {
                job: job_id(1),
                at: at(5),
                reason: LeaseExpiry::OwnerGone
            }]
        );
        assert_eq!(queue.active_leases().count(), 0);
    }

    #[test]
    fn a_reused_process_id_expires_the_lease_as_replaced() {
        let holder = pid(1, 10);
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        grant_as(&mut queue, 1, mortal("old", holder), at(0));
        let reused = OwnerObservation::Present {
            started_at: at(999),
        };
        let reaped = queue.reap(at(5), &only(holder, reused), TIMING);
        assert_eq!(reaped.expired[0].1, LeaseExpiry::OwnerReplaced);
    }

    #[test]
    fn a_live_holder_keeps_the_lease_however_old_its_heartbeat() {
        let holder = pid(1, 10);
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        grant_as(&mut queue, 1, mortal("alive", holder), at(0));
        let here = OwnerObservation::Present {
            started_at: holder.started_at(),
        };
        let reaped = queue.reap(at(100_000), &only(holder, here), TIMING);
        assert!(reaped.expired.is_empty() && reaped.jobs.is_empty());
        assert_eq!(queue.active_leases().count(), 1);
    }

    #[test]
    fn a_holder_that_was_never_observed_is_not_treated_as_dead() {
        let holder = pid(1, 10);
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        grant_as(&mut queue, 1, mortal("new", holder), at(0));
        // Within the heartbeat window, with nothing observed: stays.
        let reaped = queue.reap(at(10), &HashMap::new(), TIMING);
        assert!(reaped.expired.is_empty());
        // Past the window, still nothing observed: the deadline decides.
        let reaped = queue.reap(at(61), &HashMap::new(), TIMING);
        assert_eq!(reaped.expired[0].1, LeaseExpiry::HeartbeatOverdue);
    }

    #[test]
    fn a_waiter_whose_owner_is_gone_is_dropped_with_its_job_and_event() {
        let owner = pid(2, 20);
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        enqueue_job_as(
            &mut queue,
            1,
            mortal("gone", owner),
            Priority::default(),
            at(1),
        );

        let reaped = queue.reap(at(5), &only(owner, OwnerObservation::Absent), TIMING);

        assert_eq!(reaped.dropped.len(), 1);
        assert_eq!(reaped.dropped[0].0.id(), job_id(1));
        assert_eq!(reaped.dropped[0].1, WaiterExpiry::OwnerGone);
        assert_eq!(
            reaped.jobs[0].state(),
            &JobState::Dropped {
                queued_at: at(1),
                at: at(5),
                reason: WaiterExpiry::OwnerGone
            }
        );
        assert_eq!(
            reaped.events,
            vec![Event::WaiterDropped {
                job: job_id(1),
                at: at(5),
                reason: WaiterExpiry::OwnerGone
            }]
        );
        assert!(queue.waiting().is_empty());
        assert!(matches!(
            queue.keep_waiting(job_id(1), at(6)),
            WaiterLookup::Dropped(WaiterExpiry::OwnerGone)
        ));
    }

    #[test]
    fn reaping_twice_returns_nothing_the_second_time() {
        let (a, b) = (pid(1, 10), pid(2, 20));
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        grant_as(&mut queue, 1, mortal("holder", a), at(0));
        enqueue_job_as(
            &mut queue,
            2,
            mortal("waiter", b),
            Priority::default(),
            at(1),
        );
        let gone = HashMap::from([(a, OwnerObservation::Absent), (b, OwnerObservation::Absent)]);

        let first = queue.reap(at(5), &gone, TIMING);
        assert_eq!((first.expired.len(), first.dropped.len()), (1, 1));
        assert_eq!(first.events.len(), 2);

        let second = queue.reap(at(6), &gone, TIMING);
        assert!(second.expired.is_empty() && second.dropped.is_empty());
        assert!(second.jobs.is_empty() && second.leases.is_empty() && second.events.is_empty());
    }

    #[test]
    fn a_live_owner_whose_wait_is_stale_is_dropped_and_the_job_behind_it_opens() {
        let (head_owner, tail_owner) = (pid(1, 10), pid(2, 20));
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        enqueue_job_as(
            &mut queue,
            1,
            mortal("stalled", head_owner),
            Priority::default(),
            at(0),
        );
        enqueue_job_as(
            &mut queue,
            2,
            mortal("polling", tail_owner),
            Priority::default(),
            at(1),
        );
        // The tail keeps polling; the head's requester stopped (e.g. SIGSTOP).
        assert!(matches!(
            queue.keep_waiting(job_id(2), at(40)),
            WaiterLookup::Queued(_)
        ));
        let alive = HashMap::from([
            (
                head_owner,
                OwnerObservation::Present {
                    started_at: head_owner.started_at(),
                },
            ),
            (
                tail_owner,
                OwnerObservation::Present {
                    started_at: tail_owner.started_at(),
                },
            ),
        ]);
        // Before reaping, the tail is behind the head.
        assert!(matches!(
            queue.waiting().get(1).map(|(_, p)| p),
            Some(Placement::Waiting { .. })
        ));

        let reaped = queue.reap(at(45), &alive, TIMING);

        assert_eq!(reaped.dropped.len(), 1);
        assert_eq!(reaped.dropped[0].0.id(), job_id(1));
        assert_eq!(reaped.dropped[0].1, WaiterExpiry::SeenStale);
        let listing = queue.waiting();
        assert_eq!(listing.len(), 1);
        assert_eq!(listing[0].0.id(), job_id(2));
        assert_eq!(
            listing[0].1,
            Placement::Open {
                lane: crate::domain::testkit::lane_name("local")
            }
        );
    }

    #[test]
    fn a_wait_seen_within_the_limit_is_not_dropped_even_when_its_owner_is_unknown() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        let owner = owner_with("hb", Evidence::HeartbeatOnly);
        enqueue_job_as(&mut queue, 1, owner, Priority::default(), at(100));
        let reaped = queue.reap(at(130), &HashMap::new(), TIMING);
        assert!(reaped.dropped.is_empty());
        assert_eq!(queue.waiting().len(), 1);
        let reaped = queue.reap(at(131), &HashMap::new(), TIMING);
        assert_eq!(reaped.dropped.len(), 1);
        assert_eq!(reaped.dropped[0].1, WaiterExpiry::SeenStale);
    }

    #[test]
    fn the_staleness_limit_comes_from_the_timing_given() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        enqueue_job_as(
            &mut queue,
            1,
            owner_with("hb", Evidence::HeartbeatOnly),
            Priority::default(),
            at(0),
        );
        let tight = ReapTiming::new(secs(5));
        assert_eq!(tight.waiter_stale_after(), secs(5));
        assert!(
            queue
                .clone()
                .reap(at(10), &HashMap::new(), TIMING)
                .dropped
                .is_empty()
        );
        assert_eq!(queue.reap(at(10), &HashMap::new(), tight).dropped.len(), 1);
    }
}
