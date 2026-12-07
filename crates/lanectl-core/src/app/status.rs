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
//!   the same read: burst_grants(the jobs of the leases that survive) ──> LaneStatus::burst_leases
//!                  keeps ─ Keeps::in_force(now) ──> the keeps that count now (declared and from the settings)
//!                  recent_sightings(RECENTLY_CLEARED), lease_loads ──> GuardStatus
//!                  (the findings, flagged or being stopped, the last ended ones, and the counts of the leases that survive)
//!                  gauge_states ──> HealthStatus (the resources with a rule, and where each stands)
//!
//!   the record of the daemon (what it started with), when it runs:
//!     the caller: App::daemon_run ─> settings built from the record's input, the way the daemon built them ─> Recorded
//!     status(recorded, here, files):
//!       Recorded::of_beat(beat)          a record the beat does not name is Recorded::None (DaemonRun::belongs_to)
//!       ProgramFiles::mark(run.program)  ──> ProgramMatch::of ──> Same | Replaced | Gone | Unknown
//!       ProgramFiles::here()             ──> Caller::of ──> SameFile | Another
//!       Drift::of(the daemon's lines, this call's lines)
//!                                        ──> DaemonStatus::Running { beat, record }
//!       Effective::of(daemon, this call's settings) ──> Effective { settings, from: SettingsFrom }
//!                                        ──> GuardStatus::of and HealthStatus::of are given those settings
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
//! - Whether a lease was granted above the capacity is what its grant event
//!   says ([`StoreTx::burst_grants`](super::ports::StoreTx::burst_grants)),
//!   the one record of the slot a grant took; the lease itself does not keep
//!   it, so there is no second copy to disagree.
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
//!   One function, `GuardStatus::of`, decides it: with the guard mode `off` of the
//!   settings it is given no stray is listed (the daemon ends them at its next
//!   round), and [`GuardStatus::current`] is true only while the daemon runs, so
//!   a reader can tell the strays of the last round of a daemon that has stopped.
//! - The health part is decided the same way, by `HealthStatus::of`: only the
//!   resources with a rule in the settings it is given are listed, a rule the
//!   daemon has not read yet is "not read", the states are current only
//!   while the daemon runs, and the reactions that wait are the ones those
//!   settings still write.
//! - The part of the report that the daemon wrote (the guard and the health)
//!   is built with the settings the daemon runs with, when `status` can know
//!   them, and with the settings of this call when it cannot. [`Effective::of`]
//!   is the one place that chooses, and [`StatusReport::from`] says which it
//!   chose and why, so the report has one source for both parts. The daemon
//!   reads its settings once, when it starts, so the settings of this call
//!   (read just now) say what the daemon will do only after it is started
//!   again. What the commands do (the lanes, the waiting, the keeps) is built
//!   with the settings of this call, as it was: they are the settings the
//!   command that asked runs with.
//! - What the daemon recorded is taken for the running daemon's only when the
//!   beat names it ([`DaemonRun::belongs_to`]); a record that is not is
//!   [`Recorded::None`], whether it was left by a daemon of an older lanectl or
//!   by one that has started again since the record was read. A record whose
//!   input could not be turned into settings is [`RecordedSettings::Unreadable`]
//!   with the error of that, and never replaced by the settings of this call
//!   without saying so. A daemon that is not running leaves no record to show:
//!   what it recorded is not offered as what it last ran with.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use thiserror::Error;

use super::config_show::{Drift, config_show};
use super::context::App;
use super::error::StatusError;
use super::health_status::{CensusView, HealthStatus, ScheduleFacts};
use super::ports::{Clock, ProcessTable, ProgramFiles, SourceError, Store};
use super::run_input::RunRecord;
use super::settings::{Settings, SettingsError, SourcedSettings};
use crate::domain::cleanup::{Keep, Keeps};
use crate::domain::guard::{GuardMode, LeaseLoad, Sighting, Standing};
use crate::domain::ids::{JobId, LaneName, LeaseId, OwnerName, ResourceClass};
use crate::domain::job::{Job, WorkKind};
use crate::domain::lane::{Capacity, LaneKind};
use crate::domain::lease::{ActiveLease, LeaseExpiry};
use crate::domain::queue::{Cleaning, Placement, Queue, Reaped};
use crate::domain::time::Timestamp;
use crate::domain::watch::{
    Caller, DaemonBeat, DaemonRun, DaemonState, Here, ProgramMatch, Withheld,
};

/// One lane and the leases it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneStatus {
    /// The lane's name.
    pub name: LaneName,
    /// What kind of place it is.
    pub kind: LaneKind,
    /// Its capacity per class.
    pub capacities: BTreeMap<ResourceClass, Capacity>,
    /// Its burst per class: the most slots of a class it may hold while memory
    /// and swap have room. Empty when none is written.
    pub bursts: BTreeMap<ResourceClass, Capacity>,
    /// The leases it holds that survive a reclaim.
    pub leases: Vec<ActiveLease>,
    /// The leases of `leases` that were granted above the capacity (a burst),
    /// as their grant events say. Empty when every one is within it.
    pub burst_leases: BTreeSet<LeaseId>,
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

/// Why what a daemon recorded could not be turned into settings. It is the
/// error of the step that failed, as the settings of this call would have
/// reported it.
#[derive(Debug, Error)]
pub enum Unreadable {
    /// The recorded settings file or variables could not be read as the layers
    /// of settings (the error of the layer reader that built them).
    #[error(transparent)]
    Input(SourceError),
    /// The layers were read, and could not be put together.
    #[error(transparent)]
    Settings(#[from] SettingsError),
}

/// What the caller made of the record of the daemon: the settings built from
/// what it was started with, or why they could not be built.
#[derive(Debug)]
pub enum Recorded {
    /// There is no record.
    None,
    /// The daemon did not record what its settings were built from.
    Withheld {
        /// The record.
        run: Box<DaemonRun>,
        /// Why nothing was recorded.
        reason: Withheld,
    },
    /// The recorded input could not be turned into settings.
    Unreadable {
        /// The record.
        run: Box<DaemonRun>,
        /// What went wrong.
        why: Unreadable,
    },
    /// The settings built from the recorded input, by the same steps as the
    /// settings of this call.
    Read {
        /// The record.
        run: Box<DaemonRun>,
        /// The settings the daemon started with.
        sourced: Box<SourcedSettings>,
    },
}

impl Recorded {
    /// The record this is made of, when there is one.
    fn run(&self) -> Option<&DaemonRun> {
        match self {
            Self::None => None,
            Self::Withheld { run, .. } | Self::Unreadable { run, .. } | Self::Read { run, .. } => {
                Some(run)
            }
        }
    }

    /// This, or [`Recorded::None`] when the record is not the one of the
    /// daemon that wrote `beat`.
    fn of_beat(self, beat: &DaemonBeat) -> Self {
        match self.run() {
            Some(run) if !run.belongs_to(beat) => Self::None,
            _ => self,
        }
    }
}

/// How the program a daemon runs compares with the files there are now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgramCheck {
    /// Whether the file the daemon started as is still the same.
    pub matched: ProgramMatch,
    /// Whether the lanectl that asks is run from the same file.
    pub caller: Caller,
}

impl ProgramCheck {
    /// Whether settings built again from the record by this lanectl can differ
    /// from the ones the daemon runs with, because the defaults of a key the
    /// settings do not write are this lanectl's: it is another file than the
    /// daemon's program, or the daemon's file has been replaced since it started.
    pub fn defaults_may_differ(&self) -> bool {
        matches!(self.caller, Caller::Another | Caller::Unknown)
            || self.matched == ProgramMatch::Replaced
    }
}

/// What the record says about the settings of the daemon.
#[derive(Debug)]
pub enum RecordedSettings {
    /// The daemon did not record what its settings were built from.
    Withheld(Withheld),
    /// They could not be built from what it recorded.
    Unreadable(Arc<Unreadable>),
    /// The settings the daemon started with, and how they differ from the
    /// settings of this call.
    Read {
        /// The settings.
        settings: Box<Settings>,
        /// What differs.
        drift: Drift,
    },
}

/// What `status` found of the record of a running daemon.
#[derive(Debug)]
pub enum Record {
    /// The daemon left no record that is its own.
    None,
    /// The record of the daemon.
    Found {
        /// What it recorded about itself.
        run: Box<DaemonRun>,
        /// How its program compares with the files there are now.
        program: ProgramCheck,
        /// What it says about its settings.
        settings: RecordedSettings,
    },
}

/// Whether the daemon runs, and the record it left.
#[derive(Debug)]
pub enum DaemonStatus {
    /// No daemon ever wrote a beat in this store.
    NeverRan,
    /// The process that wrote the beat is there.
    Running {
        /// What the daemon last wrote.
        beat: DaemonBeat,
        /// What it recorded when it started, compared with this call.
        record: Record,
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
    /// `record` is used only when the daemon runs.
    fn of(beat: Option<DaemonBeat>, state: Option<DaemonState>, record: Record) -> Self {
        let (Some(beat), Some(state)) = (beat, state) else {
            return Self::NeverRan;
        };
        match state {
            DaemonState::Running => Self::Running { beat, record },
            DaemonState::NotRunning => Self::NotRunning { beat },
            DaemonState::Unknown => Self::Unknown { beat },
        }
    }
}

/// Why the settings of the part of the report that the daemon wrote are the
/// settings of this call.
#[derive(Debug, Clone)]
pub enum Why {
    /// The daemon is not running, or it is not known to be.
    NotRunning,
    /// The daemon runs and left no record of its own.
    NoRecord,
    /// The daemon runs and did not record its input, for this reason.
    Withheld(Withheld),
    /// The daemon runs and its record could not be turned into settings.
    Unreadable(Arc<Unreadable>),
}

/// Where the settings of the daemon's part of the report came from.
#[derive(Debug, Clone)]
pub enum SettingsFrom {
    /// The daemon's own, built from what it recorded when it started.
    Daemon {
        /// Whether the lanectl that built them (this one) is the same file as
        /// the daemon's program. From another file, the defaults of the keys
        /// the settings do not write are this lanectl's.
        rebuilt_by: Caller,
    },
    /// The settings of this call.
    ThisCall(Why),
}

/// The settings the part of the report that the daemon wrote is built with.
#[derive(Debug)]
pub struct Effective<'a> {
    /// The settings.
    pub settings: &'a Settings,
    /// Which they are, and why.
    pub from: SettingsFrom,
}

impl<'a> Effective<'a> {
    /// The settings of the running daemon when its record is there and can be
    /// read, and `here` otherwise, with the reason.
    pub fn of(daemon: &'a DaemonStatus, here: &'a Settings) -> Self {
        let this_call = |why| Self {
            settings: here,
            from: SettingsFrom::ThisCall(why),
        };
        match daemon {
            DaemonStatus::NeverRan
            | DaemonStatus::NotRunning { .. }
            | DaemonStatus::Unknown { .. } => this_call(Why::NotRunning),
            DaemonStatus::Running {
                record: Record::None,
                ..
            } => this_call(Why::NoRecord),
            DaemonStatus::Running {
                record: Record::Found {
                    program, settings, ..
                },
                ..
            } => match settings {
                RecordedSettings::Withheld(reason) => this_call(Why::Withheld(*reason)),
                RecordedSettings::Unreadable(why) => this_call(Why::Unreadable(Arc::clone(why))),
                RecordedSettings::Read { settings, .. } => Self {
                    settings,
                    from: SettingsFrom::Daemon {
                        rebuilt_by: program.caller,
                    },
                },
            },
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
#[derive(Debug)]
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
    /// Which settings the guard and the health parts were built with, and why.
    pub from: SettingsFrom,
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
        from: SettingsFrom,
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
            from,
            guard,
            health,
        }
    }
}

impl<S: Store, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T> {
    /// The record of the daemon that last started, when it is the one the beat
    /// names; `None` when there is none, or when it is the record of an earlier
    /// daemon. It is what a caller builds the settings of the daemon from, and
    /// passes to [`App::status`] as [`Recorded`].
    ///
    /// # Errors
    ///
    /// [`StatusError`] when the store fails.
    pub async fn daemon_run(&self) -> Result<Option<RunRecord>, StatusError> {
        let (run, beat) = self
            .ports
            .store
            .read(|tx| Ok((tx.daemon_run()?, tx.daemon_beat()?)))
            .await?;
        Ok(run.filter(|record| {
            beat.as_ref()
                .is_some_and(|beat| record.run.belongs_to(beat))
        }))
    }
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// [`App::daemon_run`], and only while the daemon that the beat names is
    /// running: a daemon that has stopped (or whose process cannot be read)
    /// leaves no record to show, as in [`App::status`]. Writes nothing.
    ///
    /// # Errors
    ///
    /// [`StatusError`] when the store fails.
    pub async fn running_daemon_run(&self) -> Result<Option<RunRecord>, StatusError> {
        let (reclaim, beat) = self.reclaimed_with_beat().await?;
        let Some(beat) = beat.filter(|beat| reclaim.daemon_state(beat) == DaemonState::Running)
        else {
            return Ok(None);
        };
        Ok(self
            .daemon_run()
            .await?
            .filter(|record| record.run.belongs_to(&beat)))
    }

    /// Reports what each lane holds, what the next command will reclaim and
    /// who waits for what. Writes nothing.
    ///
    /// `recorded` is what the caller made of [`App::daemon_run`]; it is used
    /// only when the daemon runs, and only when it is the record of that
    /// daemon. The settings of this call are the ones the `App` holds (with the
    /// layers they came from), which the daemon's are compared with, and `files`
    /// says what the daemon's program looks like now and which program asks.
    ///
    /// # Errors
    ///
    /// [`StatusError`] when the store fails.
    pub async fn status<F: ProgramFiles>(
        &self,
        recorded: Recorded,
        files: &F,
    ) -> Result<StatusReport, StatusError> {
        let here = &self.settings;
        let (reclaim, beat) = self.reclaimed_with_beat().await?;
        let state = beat.as_ref().map(|beat| reclaim.daemon_state(beat));
        let record = match (&beat, state) {
            (Some(beat), Some(DaemonState::Running)) => {
                record_of(recorded.of_beat(beat), here, files).await
            }
            _ => Record::None,
        };
        let daemon = DaemonStatus::of(beat, state, record);
        let effective = Effective::of(&daemon, &self.settings);
        let mode = effective.settings.guard().mode();
        let watched = effective.settings.health().clone();
        // What the last census found is classified again against the ledger
        // and the terms of the same settings; with no `[census]` there is
        // nothing to show, and the store is not asked.
        let census = effective
            .settings
            .census()
            .map(|settings| (effective.settings.ledger().clone(), *settings.terms()));
        let from = effective.from;
        let lines = self.settings.cleanup().keep().to_vec();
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
                let guard = GuardStatus::of(mode, &daemon, &queue, sightings, counted);
                let facts = ScheduleFacts {
                    seen: &seen,
                    runs: &runs,
                    now,
                };
                let census_view = match &census {
                    Some((ledger, terms)) => CensusView::of(ledger, terms, &tx.census_state()?),
                    None => None,
                };
                let health =
                    HealthStatus::of(&watched, &daemon, &records, &runs, &facts, census_view);
                Ok(StatusReport::from_reaped(
                    &queue,
                    reaped,
                    now,
                    &burst_jobs,
                    keeps,
                    daemon,
                    from,
                    guard,
                    health,
                ))
            })
            .await?;
        Ok(report)
    }
}

/// What `status` makes of the record of a daemon that runs: how its program
/// compares with the files there are now, and how its settings differ from
/// `here`.
async fn record_of<F: ProgramFiles>(
    recorded: Recorded,
    here: &SourcedSettings,
    files: &F,
) -> Record {
    let (run, settings) = match recorded {
        Recorded::None => return Record::None,
        Recorded::Withheld { run, reason } => (run, RecordedSettings::Withheld(reason)),
        Recorded::Unreadable { run, why } => (run, RecordedSettings::Unreadable(Arc::new(why))),
        Recorded::Read { run, sourced } => {
            let drift = Drift::of(&config_show(&sourced, false), &config_show(here, false));
            let settings = RecordedSettings::Read {
                settings: Box::new((*sourced).into_settings()),
                drift,
            };
            (run, settings)
        }
    };
    let now = files.mark(&run.program.shown).await;
    // A program that cannot be named does not stop `status`: it is said, and the
    // caller is then not known.
    let here = match files.here().await {
        Ok(seen) => Here::Named(seen),
        Err(error) => {
            tracing::warn!(%error, "the program that asks could not be named");
            Here::Unnamed
        }
    };
    let program = ProgramCheck {
        matched: ProgramMatch::of(&run.program, &now),
        caller: Caller::of(&run.program, &here),
    };
    Record::Found {
        run,
        program,
        settings,
    }
}
