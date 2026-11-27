//! `status`: what each lane holds, what is about to be reclaimed and who waits
//! for what.
//!
//! The report is built from the queue after the same reaping a writing command
//! would do, and nothing is written:
//!
//! ```text
//!   Store::read: owners ─> ProcessTable::observe ─> Store::read: Queue::new ─> Queue::reap
//!                                                                       │            │
//!                                                      lanes and the leases    Reaped::expired
//!                                                      that survive            (reported, not applied)
//!                                                           │
//!                                                      Queue::waiting() ──> each waiting job with its Placement
//! ```
//!
//! # Invariants
//!
//! - Nothing is written, so asking for the status never changes what the next
//!   command finds.
//! - The queue is reaped by the same [`Queue::reap`](crate::domain::queue::Queue::reap)
//!   the writing commands use, over the same kind of snapshot. A waiting job's
//!   [`Placement`] is therefore the one its own next poll will act on: a lease
//!   about to be reclaimed is shown as free, and the job behind it as open.
//! - The waiting list is [`Queue::waiting`](crate::domain::queue::Queue::waiting)
//!   as it is. Whether a job is in the line and whether it can have a slot are
//!   not decided here.

use std::collections::BTreeMap;

use super::context::App;
use super::error::StatusError;
use super::ports::{Clock, ProcessTable, Store};
use super::reclaim::Reclaim;
use crate::domain::ids::{LaneName, ResourceClass};
use crate::domain::job::Job;
use crate::domain::lane::{Capacity, LaneKind};
use crate::domain::lease::{ActiveLease, LeaseExpiry};
use crate::domain::queue::{Placement, Queue, Reaped};

/// One lane and the leases it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneStatus {
    /// The lane's name.
    pub name: LaneName,
    /// What kind of place it is.
    pub kind: LaneKind,
    /// Its capacity per class.
    pub capacities: BTreeMap<ResourceClass, Capacity>,
    /// The leases it holds that survive a reclaim.
    pub leases: Vec<ActiveLease>,
}

/// A lease that the next command will reclaim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpiringLease {
    /// The lease, as it stands.
    pub lease: ActiveLease,
    /// Why it will be reclaimed.
    pub reason: LeaseExpiry,
}

/// A waiting job and where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingEntry {
    /// The job.
    pub job: Job,
    /// Whether and where it can get a slot now, or why not.
    pub placement: Placement,
}

/// What `status` reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusReport {
    /// Each lane with its leases.
    pub lanes: Vec<LaneStatus>,
    /// Leases the next command will reclaim, with the reason.
    pub expiring: Vec<ExpiringLease>,
    /// The waiting jobs in line order.
    pub waiting: Vec<WaitingEntry>,
}

impl StatusReport {
    fn from_reaped(queue: &Queue, reaped: Reaped) -> Self {
        let lanes = queue
            .lanes()
            .iter()
            .map(|lane| LaneStatus {
                name: lane.name().clone(),
                kind: lane.kind(),
                capacities: lane.capacities().clone(),
                leases: queue
                    .active_leases()
                    .filter(|lease| lease.lane() == lane.name())
                    .cloned()
                    .collect(),
            })
            .collect();
        let expiring = reaped
            .expired
            .into_iter()
            .map(|(lease, reason)| ExpiringLease { lease, reason })
            .collect();
        let waiting = queue
            .waiting()
            .into_iter()
            .map(|(job, placement)| WaitingEntry {
                job: job.clone(),
                placement,
            })
            .collect();
        Self {
            lanes,
            expiring,
            waiting,
        }
    }
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W> App<S, C, I, P, R, G, W> {
    /// Reports what each lane holds, what the next command will reclaim and
    /// who waits for what. Writes nothing.
    ///
    /// # Errors
    ///
    /// [`StatusError`] when the store fails.
    pub async fn status(&self) -> Result<StatusReport, StatusError> {
        let reclaim: Reclaim = self.reclaimed().await?;
        let report = self
            .ports
            .store
            .read(move |tx| {
                let (queue, reaped) = reclaim.preview(tx)?;
                Ok(StatusReport::from_reaped(&queue, reaped))
            })
            .await?;
        Ok(report)
    }
}
