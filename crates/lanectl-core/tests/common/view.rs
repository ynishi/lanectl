//! Reading what a test left in the store.

use lanectl_core::domain::event::Event;
use lanectl_core::domain::ids::OwnerName;
use lanectl_core::domain::job::Job;
use lanectl_core::domain::lease::{ActiveLease, EndedLease, Lease};

use super::store::MemoryStore;

/// The one job whose owner is called `name`.
pub fn the_job(store: &MemoryStore, name: &str) -> Job {
    let mut jobs: Vec<Job> = store
        .jobs()
        .into_iter()
        .filter(|job| job.owner().name().as_str() == name)
        .collect();
    assert_eq!(jobs.len(), 1, "jobs of {name}: {jobs:?}");
    jobs.remove(0)
}

fn holder_name(lease: &Lease) -> &OwnerName {
    match lease {
        Lease::Active(active) => active.holder().name(),
        Lease::Ended(ended) => ended.holder().name(),
    }
}

/// The one lease whose holder is called `name`.
pub fn the_lease(store: &MemoryStore, name: &str) -> Lease {
    let mut leases: Vec<Lease> = store
        .leases()
        .into_iter()
        .filter(|lease| holder_name(lease).as_str() == name)
        .collect();
    assert_eq!(leases.len(), 1, "leases of {name}: {leases:?}");
    leases.remove(0)
}

/// The lease as an ended one; fails the test when it is still active.
pub fn ended(lease: &Lease) -> &EndedLease {
    match lease {
        Lease::Ended(ended) => ended,
        Lease::Active(_) => panic!("the lease is still active: {lease:?}"),
    }
}

/// The lease as an active one; fails the test when it has ended.
pub fn active(lease: &Lease) -> &ActiveLease {
    match lease {
        Lease::Active(active) => active,
        Lease::Ended(_) => panic!("the lease has ended: {lease:?}"),
    }
}

/// The events in order, each as the name of its kind.
pub fn event_kinds(store: &MemoryStore) -> Vec<&'static str> {
    store
        .events()
        .iter()
        .map(|event| match event {
            Event::JobQueued { .. } => "queued",
            Event::LeaseGranted { .. } => "granted",
            Event::JobFinished { .. } => "finished",
            Event::LeaseExpired { .. } => "expired",
            Event::JobCancelled { .. } => "cancelled",
            Event::WaiterDropped { .. } => "dropped",
            Event::JobWaiting { .. } => "waiting",
        })
        .collect()
}
