//! Looking a lease up by its id, and the changes that keep it alive.
//!
//! A lease is pointed at by its id and nothing else. Each operation here finds
//! the lease, applies one change and returns what became of it as a decision
//! value, so the caller reports the decision and adds none of its own. Ending a
//! lease is in the `ending` submodule's operations ([`Queue::finish_run`] and
//! [`Queue::release`]).
//!
//! ```text
//!   find_lease ──> Active | Ended | NotFound
//!   attach_child   Active: adds a process to the holder's evidence   Ended / NotFound: reported
//!   heartbeat      Active: moves the deadline                        Ended / NotFound: reported
//! ```
//!
//! # Invariants
//!
//! - The queue's own copy of the lease changes with the value returned, so the
//!   next call sees the change.
//! - A lease that has ended cannot be changed again; asking reports how it
//!   ended.

use super::Queue;
use crate::domain::ids::LeaseId;
use crate::domain::lease::{ActiveLease, EndedLease, LeaseEnd};
use crate::domain::owner::ProcessIdentity;
use crate::domain::time::Timestamp;

/// What a lease id points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseLookup {
    /// An active lease.
    Active(ActiveLease),
    /// A lease that is over.
    Ended(EndedLease),
    /// No lease of this id is known to the queue.
    NotFound,
}

/// The result of adding a child process to a lease's holder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachDecision {
    /// The process was added; this is the lease now.
    Attached(ActiveLease),
    /// The lease is over; this is how it ended.
    Ended(LeaseEnd),
    /// No lease of this id is known.
    NotFound,
}

/// The result of a heartbeat.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum HeartbeatDecision {
    /// The heartbeat was recorded; this is the lease now.
    Renewed(ActiveLease),
    /// The lease is over; this is how it ended.
    Ended(LeaseEnd),
    /// No lease of this id is known.
    NotFound,
}

impl Queue {
    /// Finds the lease an id points at, as it stands.
    pub(in crate::domain) fn find_lease(&self, id: LeaseId) -> LeaseLookup {
        if let Some(held) = self.held.iter().find(|held| held.lease.id() == id) {
            return LeaseLookup::Active(held.lease.clone());
        }
        match self.ended.iter().find(|ended| ended.id() == id) {
            Some(ended) => LeaseLookup::Ended(ended.clone()),
            None => LeaseLookup::NotFound,
        }
    }

    /// Adds a child process to the evidence of the lease's holder, so the lease
    /// stays alive as long as the child does. A holder with only a heartbeat to
    /// show then has that child as its evidence.
    pub fn attach_child(&mut self, lease_id: LeaseId, child: ProcessIdentity) -> AttachDecision {
        match self.find_lease(lease_id) {
            LeaseLookup::Active(mut lease) => {
                lease.add_process(child);
                self.put_active(&lease);
                AttachDecision::Attached(lease)
            }
            LeaseLookup::Ended(ended) => AttachDecision::Ended(ended.end()),
            LeaseLookup::NotFound => AttachDecision::NotFound,
        }
    }

    /// Records that the holder called in, moving the deadline.
    pub fn heartbeat(&mut self, lease_id: LeaseId, now: Timestamp) -> HeartbeatDecision {
        match self.find_lease(lease_id) {
            LeaseLookup::Active(mut lease) => {
                lease.heartbeat(now);
                self.put_active(&lease);
                HeartbeatDecision::Renewed(lease)
            }
            LeaseLookup::Ended(ended) => HeartbeatDecision::Ended(ended.end()),
            LeaseLookup::NotFound => HeartbeatDecision::NotFound,
        }
    }

    /// Replaces the stored active lease of the same id.
    fn put_active(&mut self, lease: &ActiveLease) {
        for held in self
            .held
            .iter_mut()
            .filter(|held| held.lease.id() == lease.id())
        {
            held.lease = lease.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::lease::{LeaseExpiry, LeaseTerms};
    use crate::domain::owner::Evidence;
    use crate::domain::testkit::{
        at, expire_holder, grant_as, lease_id, owner_with, pid, queue_of, secs,
    };

    fn queue() -> Queue {
        queue_of(&[("local", &[("build", 4)])])
    }

    #[test]
    fn find_lease_tells_active_ended_and_unknown_apart() {
        let holder = pid(1, 10);
        let mut queue = queue();
        grant_as(
            &mut queue,
            1,
            owner_with("o", Evidence::process(holder)),
            at(0),
        );
        grant_as(
            &mut queue,
            2,
            owner_with("o", Evidence::HeartbeatOnly),
            at(0),
        );
        expire_holder(&mut queue, holder, 5);
        assert!(matches!(
            queue.find_lease(lease_id(2)),
            LeaseLookup::Active(_)
        ));
        assert!(matches!(
            queue.find_lease(lease_id(1)),
            LeaseLookup::Ended(_)
        ));
        assert_eq!(queue.find_lease(lease_id(9)), LeaseLookup::NotFound);
    }

    #[test]
    fn attach_child_adds_to_a_process_list() {
        let (a, child) = (pid(1, 10), pid(9, 90));
        let mut queue = queue();
        grant_as(&mut queue, 1, owner_with("o", Evidence::process(a)), at(0));
        let AttachDecision::Attached(lease) = queue.attach_child(lease_id(1), child) else {
            panic!("the lease is active");
        };
        let listed: Vec<_> = lease.holder().evidence().identities().copied().collect();
        assert_eq!(listed, vec![a, child]);
        // The queue's copy changed too.
        assert_eq!(queue.owners_to_observe(), vec![a, child]);
    }

    #[test]
    fn attach_child_turns_heartbeat_only_evidence_into_that_one_process() {
        let child = pid(9, 90);
        let mut queue = queue();
        grant_as(
            &mut queue,
            1,
            owner_with("o", Evidence::HeartbeatOnly),
            at(0),
        );
        let AttachDecision::Attached(lease) = queue.attach_child(lease_id(1), child) else {
            panic!("the lease is active");
        };
        assert_eq!(lease.holder().evidence(), &Evidence::process(child));
    }

    #[test]
    fn attach_child_on_an_ended_lease_reports_how_it_ended_and_an_unknown_id_is_not_found() {
        let holder = pid(1, 10);
        let mut queue = queue();
        grant_as(
            &mut queue,
            1,
            owner_with("o", Evidence::process(holder)),
            at(0),
        );
        expire_holder(&mut queue, holder, 5);
        assert_eq!(
            queue.attach_child(lease_id(1), pid(9, 90)),
            AttachDecision::Ended(LeaseEnd::Expired(LeaseExpiry::OwnerGone))
        );
        assert_eq!(
            queue.attach_child(lease_id(7), pid(9, 90)),
            AttachDecision::NotFound
        );
    }

    #[test]
    fn heartbeat_moves_the_deadline_for_an_active_lease() {
        let mut queue = queue();
        grant_as(
            &mut queue,
            1,
            owner_with("o", Evidence::HeartbeatOnly),
            at(0),
        );
        let HeartbeatDecision::Renewed(lease) = queue.heartbeat(lease_id(1), at(50)) else {
            panic!("the lease is active");
        };
        assert_eq!(lease.heartbeat_at(), at(50));
        assert_eq!(lease.heartbeat_deadline(), at(110));
        assert_eq!(lease.terms(), LeaseTerms::new(secs(60)));
        // A second heartbeat is read back from the queue, not from a stale copy.
        let HeartbeatDecision::Renewed(again) = queue.heartbeat(lease_id(1), at(70)) else {
            panic!("still active");
        };
        assert_eq!(again.heartbeat_deadline(), at(130));
    }

    #[test]
    fn heartbeat_on_an_ended_lease_or_an_unknown_id_changes_nothing() {
        let holder = pid(1, 10);
        let mut queue = queue();
        grant_as(
            &mut queue,
            1,
            owner_with("o", Evidence::process(holder)),
            at(0),
        );
        expire_holder(&mut queue, holder, 5);
        assert_eq!(
            queue.heartbeat(lease_id(1), at(6)),
            HeartbeatDecision::Ended(LeaseEnd::Expired(LeaseExpiry::OwnerGone))
        );
        assert_eq!(
            queue.heartbeat(lease_id(2), at(6)),
            HeartbeatDecision::NotFound
        );
    }
}
