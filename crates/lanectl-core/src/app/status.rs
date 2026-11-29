//! `status`: what each lane holds, what is about to be reclaimed, who waits
//! for what, whether the daemon runs and what the guard has seen.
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
//!
//!   the same read: keeps ─ Keeps::in_force(now) ──> the keeps that count now (declared and from the settings)
//!                  recent_sightings(RECENTLY_CLEARED), lease_loads ──> GuardStatus
//!                  (the findings, flagged or being stopped, the last ended ones, and the counts of the leases that survive)
//!                  gauge_states ──> HealthStatus (the resources with a rule, and where each stands)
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
//!   not decided here. A job for a workspace held for a cleaning is shown
//!   waiting with the reason that says so, and the holds themselves are the
//!   queue's after the same reaping.
//! - Whether the daemon runs is [`DaemonBeat::state`], which asks the owner's
//!   test of life about the process that wrote the beat; the process is
//!   observed outside any transaction, in the same call as the lease holders'.
//!   A store that never held a beat is [`DaemonStatus::NeverRan`], a different
//!   answer from a daemon that is not running now.
//! - The guard's part is what the daemon stored, shown by what each sighting
//!   [stands for](crate::domain::guard::Sighting::standing): a stray, and one
//!   that is being asked to stop, are findings, a cleared one is recently
//!   cleared, and a suspected one is not shown, because it is not yet a
//!   finding, and so is one that could not be asked to stop. How far the
//!   asking of a finding to stop has got, that it was refused, and that a
//!   process that was killed was seen there afterwards, are what the sighting
//!   says ([`Sighting::stopping`], [`Sighting::not_stopping`]); `status` does
//!   not decide them. What a sighting says after a change of mode is what the
//!   daemon stored at its latest round: a build that was being stopped under
//!   `enforce` is suspected again, and so not shown, once a round in another
//!   mode has seen it. A load is shown only for a lease
//!   that is active after the reaping. Whether a process is a stray is the
//!   guard's decision and is not made again here.
//! - A stored stray is not presented as current when it may not be.
//!   One function, `GuardStatus::of`, decides it: with the guard mode `off` of this
//!   call no stray is listed (the daemon ends them at its next round), and
//!   [`GuardStatus::current`] is true only while the daemon runs, so a reader
//!   can tell the strays of the last round of a daemon that has stopped.
//! - The health part is decided the same way, by `HealthStatus::of`: only the
//!   resources with a rule in the settings of this call are listed, a rule the
//!   daemon has not read yet is "not read", the states are current only
//!   while the daemon runs, and the reactions that wait are the ones the
//!   settings of this call still write.

use std::collections::BTreeMap;

use super::context::App;
use super::error::StatusError;
use super::health_status::{HealthStatus, ScheduleFacts};
use super::ports::{Clock, ProcessTable, Store};
use super::reclaim::Reclaim;
use crate::domain::cleanup::{Keep, Keeps};
use crate::domain::guard::{GuardMode, LeaseLoad, Sighting, Standing};
use crate::domain::ids::{LaneName, LeaseId, OwnerName, ResourceClass};
use crate::domain::job::{Job, WorkKind};
use crate::domain::lane::{Capacity, LaneKind};
use crate::domain::lease::{ActiveLease, LeaseExpiry};
use crate::domain::queue::{Cleaning, Placement, Queue, Reaped};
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

/// How many build entries were seen below one active lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadStatus {
    /// The lease.
    pub lease: LeaseId,
    /// Who holds it.
    pub owner: OwnerName,
    /// Whether it holds a command lanectl runs or a manual hold.
    pub kind: WorkKind,
    /// What was counted below it.
    pub load: LeaseLoad,
}

/// What the guard has seen: the builds outside a lease and the builds below
/// each lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardStatus {
    /// What the guard does with what it sees.
    pub mode: GuardMode,
    /// Whether the strays are what a running daemon found at its latest
    /// round. When the daemon is not running (or its state is not known) they
    /// are from its last round, and may no longer be true.
    pub current: bool,
    /// The flagged builds that no lease covers, oldest first, including those
    /// that are being asked to stop. Empty when `mode` is `off`: what is
    /// stored then is left over from before.
    pub strays: Vec<Sighting>,
    /// The sightings that ended last, newest first, at most
    /// [`RECENTLY_CLEARED`].
    pub recently_cleared: Vec<Sighting>,
    /// The leases that have a count, with what was counted.
    pub loads: Vec<LoadStatus>,
}

/// How many ended sightings `status` shows.
pub const RECENTLY_CLEARED: usize = 10;

/// What `status` reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusReport {
    /// Each lane with its leases.
    pub lanes: Vec<LaneStatus>,
    /// Leases the next command will reclaim, with the reason.
    pub expiring: Vec<ExpiringLease>,
    /// The waiting jobs in line order.
    pub waiting: Vec<WaitingEntry>,
    /// The workspaces held for a cleaning, as they stand after the reaping:
    /// a hold whose holder is gone or whose time is up is not listed.
    pub cleanings: Vec<Cleaning>,
    /// The keeps in force now: the declarations that have not ended, and the
    /// lines of the settings.
    pub keeps: Vec<Keep>,
    /// Whether the daemon runs.
    pub daemon: DaemonStatus,
    /// What the guard has seen.
    pub guard: GuardStatus,
    /// The resources the health check watches.
    pub health: HealthStatus,
}

impl GuardStatus {
    /// The guard's part of the report, and the one place that decides what of
    /// the stored record is shown as current:
    ///
    /// - a stray is listed only when `mode` is not `off`; with the mode `off`
    ///   the stored strays are leftovers that the daemon ends at its next
    ///   round;
    /// - the strays are `current` only while the daemon runs; otherwise they
    ///   are from its last round.
    fn of(
        mode: GuardMode,
        daemon: &DaemonStatus,
        queue: &Queue,
        sightings: Vec<Sighting>,
        counted: Vec<LeaseLoad>,
    ) -> Self {
        let mut strays = Vec::new();
        let mut ended = Vec::new();
        let follows = mode.active().is_some();
        for sighting in sightings {
            match sighting.standing() {
                Standing::Stray | Standing::Stopping | Standing::Refused if follows => {
                    strays.push(sighting);
                }
                Standing::Stray | Standing::Stopping | Standing::Refused | Standing::Suspected => {}
                Standing::Cleared => ended.push(sighting),
            }
        }
        let loads = counted
            .into_iter()
            .filter_map(|load| {
                let lease = queue
                    .active_leases()
                    .find(|lease| lease.id() == load.lease)?;
                Some(LoadStatus {
                    lease: load.lease,
                    owner: lease.holder().name().clone(),
                    kind: lease.kind(),
                    load,
                })
            })
            .collect();
        Self {
            mode,
            current: matches!(daemon, DaemonStatus::Running { .. }),
            strays,
            recently_cleared: ended,
            loads,
        }
    }
}

impl StatusReport {
    fn from_reaped(
        queue: &Queue,
        reaped: Reaped,
        keeps: Vec<Keep>,
        daemon: DaemonStatus,
        guard: GuardStatus,
        health: HealthStatus,
    ) -> Self {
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
            cleanings: queue.cleanings().to_vec(),
            keeps,
            daemon,
            guard,
            health,
        }
    }
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// Reports what each lane holds, what the next command will reclaim and
    /// who waits for what. Writes nothing.
    ///
    /// # Errors
    ///
    /// [`StatusError`] when the store fails.
    pub async fn status(&self) -> Result<StatusReport, StatusError> {
        let (reclaim, beat) = self.reclaimed_with_beat().await?;
        let daemon = DaemonStatus::of(beat, &reclaim);
        let mode = self.settings.guard().mode();
        let watched = self.settings.health().clone();
        let lines = self.settings.cleanup().keep().to_vec();
        let report = self
            .ports
            .store
            .read(move |tx| {
                let now = reclaim.now;
                let (queue, reaped) = reclaim.preview(tx)?;
                let sightings = tx.recent_sightings(RECENTLY_CLEARED)?;
                let counted = tx.lease_loads()?;
                let records = tx.gauge_states()?;
                let runs = tx.reaction_runs()?;
                let seen = tx.schedules()?;
                let keeps = Keeps::new(tx.keeps()?, lines).in_force(now).all().to_vec();
                let guard = GuardStatus::of(mode, &daemon, &queue, sightings, counted);
                let facts = ScheduleFacts {
                    seen: &seen,
                    runs: &runs,
                    now,
                };
                let health = HealthStatus::of(&watched, &daemon, &records, &runs, &facts);
                Ok(StatusReport::from_reaped(
                    &queue, reaped, keeps, daemon, guard, health,
                ))
            })
            .await?;
        Ok(report)
    }
}
