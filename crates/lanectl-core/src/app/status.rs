//! `status`: what each lane holds, what is about to be reclaimed, who waits
//! for what, the daemon that answers and what the guard has seen.
//!
//! The report is built from the queue after the same reaping a writing command
//! would do, and nothing is written:
//!
//! ```text
//!   Store::read: owners ─> ProcessTable::observe ─> Store::read: Queue::new ─> Queue::reap
//!                                                       │                │
//!                                              lanes and the leases    Reaped::expired
//!                                              that survive            (reported, not applied)
//!                                                       │
//!                                              Queue::waiting() ──> each waiting job with its Placement
//!
//!   the same read: daemon_beat, daemon_run ──> DaemonStatus { beat, record }
//!                  burst_grants(the jobs of the leases that survive) ──> LaneStatus::burst_leases
//!                  keeps ─ Keeps::in_force(now) ──> the keeps that count now (declared and from the settings)
//!                  recent_sightings(RECENTLY_CLEARED), lease_loads ──> GuardStatus
//!                  (the findings, flagged or being stopped, the last ended ones, and the counts of the leases that survive)
//!                  gauge_states ──> HealthStatus (the resources with a rule, and where each stands)
//!
//!   the record of the daemon (what it started with):
//!       ProgramFiles::mark(run.program)  ──> ProgramMatch::of ──> Same | Replaced | Gone | Unknown
//!                                        ──> DaemonStatus { beat, record: Record::Found }
//! ```
//!
//! # Invariants
//!
//! - Nothing is written, so asking for the status never changes what the next
//!   command finds.
//! - The daemon answers `status` itself, so the report is the running
//!   daemon's, built with the App's own settings: the lanes, the guard and
//!   the health parts have one source.
//! - The daemon records its start (its first beat and its record) before its
//!   server answers anything, so the report always has a beat. A store with no
//!   beat is a store the daemon did not start on: that is
//!   [`StoreError::Corrupt`](super::ports::StoreError::Corrupt), never a
//!   report of a daemon that is not there.
//! - The queue is reaped by the same [`Queue::reap`](crate::domain::queue::Queue::reap)
//!   the writing commands use, over the same kind of snapshot. A waiting job's
//!   [`Placement`] is therefore the one its own next poll will act on: a lease
//!   about to be reclaimed is shown as free, and the job behind it as open.
//! - The waiting list is [`Queue::waiting`](crate::domain::queue::Queue::waiting)
//!   as it is. Whether a job is in the line and whether it can have a slot are
//!   not decided here. A job for a workspace held for a cleaning is shown
//!   waiting with the reason that says so, and the holds themselves are the
//!   queue's after the same reaping.
//! - Whether a lease was granted above the capacity is what its grant event
//!   says ([`StoreTx::burst_grants`](super::ports::StoreTx::burst_grants)),
//!   the one record of the slot a grant took; the lease itself does not keep
//!   it, so there is no second copy to disagree.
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
//!   mode has seen it. A load is shown only for a lease that is active after
//!   the reaping. Whether a process is a stray is the guard's decision and is
//!   not made again here. With the guard mode `off` no stray is listed (the
//!   daemon ends them at its next round).
//! - A daemon that left no record of its program is [`Record::None`]: the
//!   report then does not say which program runs.

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use super::context::App;
use super::error::StatusError;
use super::health_status::{CensusView, HealthStatus, ScheduleFacts};
use super::ports::{Clock, ProcessTable, ProgramFiles, Store, StoreError, StoreTx};
use crate::domain::cleanup::{Keep, Keeps};
use crate::domain::guard::{GuardMode, LeaseLoad, Sighting, Standing};
use crate::domain::health::Bytes;
use crate::domain::history::{LogFilter, LogKind, RecordLimit};
use crate::domain::ids::{JobId, LaneName, LeaseId, OwnerName, ResourceClass};
use crate::domain::job::{Job, WorkKind};
use crate::domain::lane::{Capacity, LaneKind};
use crate::domain::lease::{ActiveLease, LeaseExpiry};
use crate::domain::queue::{Cleaning, Placement, Queue, Reaped};
use crate::domain::space::Pressure;
use crate::domain::time::Timestamp;
use crate::domain::watch::{DaemonBeat, DaemonRun, ProgramMatch, WatchEvent, WatchKind};

/// The last reclaim of space: its need, what it picked and freed, and how
/// much it left short.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct LastReclaim {
    /// When it ended.
    pub at: Timestamp,
    /// How far it was allowed to reach.
    pub pressure: Pressure,
    /// How much was wanted.
    pub need: Bytes,
    /// How many occupants it picked.
    pub picked: u32,
    /// The space the picked occupants took when they were measured.
    pub total: Bytes,
    /// What the disk says was freed; none when it could not be read.
    pub freed: Option<Bytes>,
    /// How much was still short after it (its `NeedUnmet`); none when the
    /// need was met.
    pub short: Option<Bytes>,
}

/// The last reclaim of space recorded, with the `NeedUnmet` recorded after
/// it, if any. `None` when no reclaim has been recorded.
fn last_reclaim(tx: &dyn StoreTx) -> Result<Option<LastReclaim>, StoreError> {
    let Ok(one) = RecordLimit::new(1) else {
        return Ok(None);
    };
    let of_kind = |kind: WatchKind| LogFilter {
        job: None,
        kinds: BTreeSet::from([LogKind::Daemon(kind)]),
    };
    let reclaimed = tx.watch_events_since(
        Timestamp::from_micros(0),
        &of_kind(WatchKind::SpaceReclaimed),
        one,
    )?;
    let Some((
        _,
        WatchEvent::SpaceReclaimed {
            at,
            pressure,
            need,
            picked,
            total,
            freed,
            ..
        },
    )) = reclaimed.into_iter().next()
    else {
        return Ok(None);
    };
    let short = tx
        .watch_events_since(at, &of_kind(WatchKind::NeedUnmet), one)?
        .into_iter()
        .find_map(|(_, event)| match event {
            WatchEvent::NeedUnmet { short, .. } => Some(short),
            _ => None,
        });
    Ok(Some(LastReclaim {
        at,
        pressure,
        need,
        picked,
        total,
        freed,
        short,
    }))
}

/// One lane and the leases it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct LaneStatus {
    /// The lane's name.
    pub name: LaneName,
    /// What kind of place it is.
    pub kind: LaneKind,
    /// Its capacity per class.
    pub capacities: BTreeMap<ResourceClass, Capacity>,
    /// Its burst per class: the most slots of a class it may hold while the
    /// memory pressure is normal. Empty when none is written.
    pub bursts: BTreeMap<ResourceClass, Capacity>,
    /// The leases it holds that survive a reclaim.
    pub leases: Vec<ActiveLease>,
    /// The leases of `leases` that were granted above the capacity (a burst),
    /// as their grant events say. Empty when every one is within it.
    pub burst_leases: BTreeSet<LeaseId>,
}

/// A lease that the next command will reclaim.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct ExpiringLease {
    /// The lease, as it stands.
    pub lease: ActiveLease,
    /// Why it will be reclaimed.
    pub reason: LeaseExpiry,
}

/// A waiting job and where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct WaitingEntry {
    /// The job.
    pub job: Job,
    /// Whether and where it can get a slot now, or why not.
    pub placement: Placement,
}

/// How the program a daemon runs compares with the files there are now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct ProgramCheck {
    /// Whether the file the daemon started as is still the same.
    pub matched: ProgramMatch,
}

/// What `status` found of the record the daemon made of itself when it
/// started.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Record {
    /// The daemon left no record.
    None,
    /// The record of the daemon.
    Found {
        /// What it recorded about itself.
        run: Box<DaemonRun>,
        /// How its program compares with the files there are now.
        program: ProgramCheck,
    },
}

/// The daemon that answers `status`, and the record it made of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct DaemonStatus {
    /// Its beat: its process, when it started and its last round.
    pub beat: DaemonBeat,
    /// What it recorded when it started.
    pub record: Record,
}

/// The store holds no beat: the daemon that reads it did not record its start.
#[derive(Debug, Error)]
#[error("the daemon has not recorded its start")]
struct NoBeat;

/// How many build entries were seen below one active lease.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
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
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct GuardStatus {
    /// What the guard does with what it sees.
    pub mode: GuardMode,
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
#[derive(Debug)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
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
    /// The daemon that answers.
    pub daemon: DaemonStatus,
    /// What the guard has seen.
    pub guard: GuardStatus,
    /// The resources the health check watches.
    pub health: HealthStatus,
    /// The last reclaim of space; `None` when none has been recorded.
    pub space: Option<LastReclaim>,
}

impl GuardStatus {
    /// The guard's part of the report, and the one place that decides what of
    /// the stored record is shown: a stray is listed only when `mode` is not
    /// `off`; with the mode `off` the stored strays are leftovers that the
    /// daemon ends at its next round.
    fn of(
        mode: GuardMode,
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
            strays,
            recently_cleared: ended,
            loads,
        }
    }
}

impl StatusReport {
    #[expect(
        clippy::too_many_arguments,
        reason = "one value per part of the report, all read in the one transaction of `status`"
    )]
    fn from_reaped(
        queue: &Queue,
        reaped: Reaped,
        now: Timestamp,
        burst_jobs: &BTreeSet<JobId>,
        keeps: Vec<Keep>,
        daemon: DaemonStatus,
        guard: GuardStatus,
        health: HealthStatus,
    ) -> Self {
        let lanes = queue
            .lanes()
            .iter()
            .map(|lane| {
                let leases: Vec<ActiveLease> = queue
                    .active_leases()
                    .filter(|lease| lease.lane() == lane.name())
                    .cloned()
                    .collect();
                let burst_leases = leases
                    .iter()
                    .filter(|lease| burst_jobs.contains(&lease.job()))
                    .map(ActiveLease::id)
                    .collect();
                LaneStatus {
                    name: lane.name().clone(),
                    kind: lane.kind(),
                    capacities: lane.capacities().clone(),
                    bursts: lane.bursts().clone(),
                    leases,
                    burst_leases,
                }
            })
            .collect();
        let expiring = reaped
            .expired
            .into_iter()
            .map(|(lease, reason)| ExpiringLease { lease, reason })
            .collect();
        let waiting = queue
            .waiting(now)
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
            space: None,
        }
    }
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// Reports what each lane holds, what the next command will reclaim, who
    /// waits for what and the daemon that answers. `files` says what the
    /// daemon's program looks like now. Writes nothing.
    ///
    /// # Errors
    ///
    /// [`StatusError`] when the store fails, or holds no beat
    /// ([`StoreError::Corrupt`]).
    pub async fn status<F: ProgramFiles>(&self, files: &F) -> Result<StatusReport, StatusError> {
        let (reclaim, (beat, run)) = self
            .reclaimed_reading(|tx| Ok((tx.daemon_beat()?, tx.daemon_run()?)))
            .await?;
        let beat = beat.ok_or_else(|| StoreError::Corrupt(Box::new(NoBeat)))?;
        let daemon = DaemonStatus {
            beat,
            record: record_of(run, files).await,
        };
        let settings = &self.settings;
        let mode = settings.guard().mode();
        let watched = settings.health().clone();
        // What the last census found is classified again against the terms of
        // the same settings; with no `[census]` there is nothing to show, and
        // the store is not asked.
        let census = settings.census().map(|census| *census.terms());
        let lines = settings.cleanup().keep().to_vec();
        let report = self
            .ports
            .store
            .read(move |tx| {
                let now = reclaim.now;
                let (queue, reaped) = reclaim.preview(tx)?;
                let held: BTreeSet<JobId> = queue.active_leases().map(ActiveLease::job).collect();
                let burst_jobs = tx.burst_grants(&held)?;
                let sightings = tx.recent_sightings(RECENTLY_CLEARED)?;
                let counted = tx.lease_loads()?;
                let records = tx.gauge_states()?;
                let runs = tx.reaction_runs()?;
                let seen = tx.schedules()?;
                let keeps = Keeps::new(tx.keeps()?, lines).in_force(now).all().to_vec();
                let guard = GuardStatus::of(mode, &queue, sightings, counted);
                let facts = ScheduleFacts {
                    seen: &seen,
                    runs: &runs,
                    now,
                };
                let census_view = match &census {
                    Some(terms) => CensusView::of(terms, &tx.census_state()?),
                    None => None,
                };
                let health = HealthStatus::of(&watched, &records, &facts, census_view);
                let space = last_reclaim(tx)?;
                let mut report = StatusReport::from_reaped(
                    &queue,
                    reaped,
                    now,
                    &burst_jobs,
                    keeps,
                    daemon,
                    guard,
                    health,
                );
                report.space = space;
                Ok(report)
            })
            .await?;
        Ok(report)
    }
}

/// What `status` makes of the record of the daemon: how its program compares
/// with the files there are now.
async fn record_of<F: ProgramFiles>(run: Option<DaemonRun>, files: &F) -> Record {
    let Some(run) = run else {
        return Record::None;
    };
    let now = files.mark(&run.program.shown).await;
    let program = ProgramCheck {
        matched: ProgramMatch::of(&run.program, &now),
    };
    Record::Found {
        run: Box::new(run),
        program,
    }
}
