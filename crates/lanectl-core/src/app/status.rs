//! `status`: what each lane holds, what is about to be reclaimed, who waits
//! for what and whether the daemon runs.
//!
//! The report is built from the queue after the same reaping a writing command
//! would do, and nothing is written:
//!
//! ```text
//!   Store::read: owners, daemon beat ─> ProcessTable::observe ─> Store::read: Queue::new ─> Queue::reap
//!                       │                  (one call for both)                 │                │
//!                       │                                         lanes and the leases    Reaped::expired
//!                       │                                         that survive            (reported, not applied)
//!                       │                                              │
//!                       │                                         Queue::waiting() ──> each waiting job with its Placement
//!                       └─> DaemonBeat::state(observations) ──> DaemonStatus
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
//! - Whether the daemon runs is [`DaemonBeat::state`], which asks the owner's
//!   test of life about the process that wrote the beat; the process is
//!   observed outside any transaction, in the same call as the lease holders'.
//!   A store that never held a beat is [`DaemonStatus::NeverRan`], a different
//!   answer from a daemon that is not running now.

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
use crate::domain::watch::{DaemonBeat, DaemonState};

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

/// Whether the daemon runs, and the record it left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonStatus {
    /// No daemon ever wrote a beat in this store.
    NeverRan,
    /// The process that wrote the beat is there.
    Running {
        /// What the daemon last wrote.
        beat: DaemonBeat,
    },
    /// The process that wrote the beat is gone, or its id belongs to another
    /// process now.
    NotRunning {
        /// What the daemon last wrote.
        beat: DaemonBeat,
    },
    /// The process that wrote the beat could not be read, so nothing is known.
    Unknown {
        /// What the daemon last wrote.
        beat: DaemonBeat,
    },
}

impl DaemonStatus {
    fn of(beat: Option<DaemonBeat>, reclaim: &Reclaim) -> Self {
        let Some(beat) = beat else {
            return Self::NeverRan;
        };
        match reclaim.daemon_state(&beat) {
            DaemonState::Running => Self::Running { beat },
            DaemonState::NotRunning => Self::NotRunning { beat },
            DaemonState::Unknown => Self::Unknown { beat },
        }
    }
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
    /// Whether the daemon runs.
    pub daemon: DaemonStatus,
}

impl StatusReport {
    fn from_reaped(queue: &Queue, reaped: Reaped, daemon: DaemonStatus) -> Self {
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
            daemon,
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
        let (reclaim, beat) = self.reclaimed_with_beat().await?;
        let daemon = DaemonStatus::of(beat, &reclaim);
        let report = self
            .ports
            .store
            .read(move |tx| {
                let (queue, reaped) = reclaim.preview(tx)?;
                Ok(StatusReport::from_reaped(&queue, reaped, daemon))
            })
            .await?;
        Ok(report)
    }
}
