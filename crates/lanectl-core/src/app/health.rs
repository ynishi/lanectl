//! `health_tick`: one round of the health check, which reads the watched
//! resources, judges each against its rule and records what changed.
//!
//! ```text
//!   1. no transaction   for each watch in the settings (a disk for each name, memory, swap, pressure):
//!                       Probe::disk_free / memory_available / swap_used / memory_pressure,
//!                       each raced against Clock::sleep(timing.probe_timeout)
//!                       (an error or a timeout is `Probe::Failed`)
//!                       with a group of processes watched: ProcessTable::usage once, under the same
//!                       limit; then, after `now` is taken, ProcessGroup::measure(usage, now) for each
//!                       group (a listing that failed or timed out is `Probe::Failed` for every group)
//!   2. Store::write     gauge_states ─> GaugeRecord::kept_for(the watch, found by its GaugeId): another subject,
//!                       a new record; a level the rule no longer has is normal; no watch any more, the
//!                       record is deleted
//!                       ─> GaugeRecord::assess(probe, now, watch), one thing at a time
//!                       ─> put_gauge_state (what changed) + append_watch_event (what it recorded)
//!                       ─> the orders of the alerts of this round, and for each alarm of the rules
//!                          whether it still alerts (`AlarmStatus`: Unread after a read that failed)
//!   3. after the commit a read that failed is logged: a warning on the round its probe state turned
//!                       failing, a debug line on the rounds that go on failing
//!
//!   no rule written: nothing is read and nothing is written
//! ```
//!
//! The schedules are not part of this round: the slow loop asks `schedule_round`
//! for them next, and a round with no rule and no schedule calls neither the
//! probe nor the store.
//!
//! # Invariants
//!
//! - A resource is read only when a rule for it is written. With no rule the
//!   round is empty: no probe call, no store call.
//! - The process table is listed only in a round that watches a group of
//!   processes, once however many groups there are, under `timing.probe_timeout`
//!   like a probe's read; the time of the round is taken after it, and a
//!   group's reading is [`ProcessGroup::measure`]'s. This function does not
//!   decide which process belongs to a group.
//! - A resource is never read inside a transaction (as a process is not): the
//!   readings come first, and the one write of the round judges them and
//!   stores the result together, so a round is all stored or not at all.
//! - A read cannot hold the round: each one is given up after
//!   `timing.probe_timeout` and judged as a failed read. Giving up drops the
//!   future of the read, which the [`Probe`] port allows; what the adapter
//!   does with a read that is still running is its own business.
//! - The use case never builds an order and never decides what a failed read,
//!   a level that is covered or a state of another rule means:
//!   [`GaugeRecord::assess`] returns the events, the order (at most one for a
//!   thing in a round) and whether the probe turned failing,
//!   [`GaugeRecord::kept_for`] says whether a stored record is still the
//!   rule's and fits its levels to it, and this function stores the first,
//!   hands back the second and words the third. Whether an alarm still alerts
//!   is [`GaugeRecord::assess`]'s too ([`AlarmStatus`], from the states it
//!   leaves the levels in); this function only hands it back with the orders,
//!   for the daemon's [`PendingAlerts`](crate::domain::health::PendingAlerts). A record is found by the name
//!   of the watch ([`GaugeId`]) and nothing else. What runs an order is the
//!   daemon's reaction loop.
//! - A failed read is a [`Probe::Failed`], never an error of the round: the
//!   other resources are still judged. A resource that keeps failing warns once.
//! - A record of a resource nobody watches any more is deleted, so a rule
//!   written back later starts from nothing; a record of a rule that is about
//!   something else now (the disk's path changed) is replaced by a new one,
//!   with no event, and is never recovered by a reading of another volume.
//!
//! # Errors
//!
//! [`HealthError::Store`]: the write failed, so nothing of the round was kept.
//! The daemon logs it and the next round reads again.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use thiserror::Error;

use super::context::App;
use super::error::HealthError;
use super::ports::{Clock, ListError, Probe, ProbeError, ProcessTable, Store, StoreError, StoreTx};
use crate::domain::guard::ProcessUsage;
use crate::domain::health::{
    self, Alarm, AlarmStatus, GaugeId, GaugeRecord, ProcessGroup, ReactionOrder, Reading, Watched,
};
use crate::domain::time::{Span, Timestamp};

/// Why a resource could not be read this round.
#[derive(Debug, Error)]
enum Lost {
    /// The probe said it could not.
    #[error("the probe could not read it")]
    Failed(#[source] ProbeError),
    /// The process table could not be listed. The listing is one read shared
    /// by every group, so its error is shared too.
    #[error("the process table could not be read")]
    Listing(#[source] Arc<ListError>),
    /// The read did not return within `timing.probe_timeout`.
    #[error("the read did not return within {0:?}")]
    TimedOut(Span),
}

/// Why the one listing of the process table of this round gave nothing.
#[derive(Debug, Clone)]
enum ListingLoss {
    /// The port said it could not.
    Failed(Arc<ListError>),
    /// The listing did not return within `timing.probe_timeout`.
    TimedOut(Span),
}

impl ListingLoss {
    /// The loss as one group of processes meets it.
    fn lost(&self) -> Lost {
        match self {
            Self::Failed(error) => Lost::Listing(Arc::clone(error)),
            Self::TimedOut(limit) => Lost::TimedOut(*limit),
        }
    }
}

/// What one resource's read gave, with what it is judged by.
struct Taken {
    watched: Watched,
    probe: health::Probe,
    /// Why there is no reading, when there is none.
    lost: Option<Lost>,
}

/// How a watch is read in a round: by the probe, now, or from the one listing
/// of the process table once the time of the round is known.
enum Read {
    /// What the probe gave.
    Probed(Result<Reading, Lost>),
    /// A group of processes, measured from the listing.
    Listed(ProcessGroup),
}

/// A read that did not give a reading, once the round was judged.
struct Loss {
    gauge: GaugeId,
    why: Lost,
    /// Whether this round moved the resource into a failing state.
    turned: bool,
}

/// What the write of one round decided.
struct Judged {
    orders: Vec<ReactionOrder>,
    statuses: Vec<(Alarm, AlarmStatus)>,
    losses: Vec<Loss>,
}

/// What one round of the health check gave the daemon: the orders its alerts
/// made, and whether each alarm of the rules still asks to be answered, so
/// that the daemon, which keeps an order that could not be run at once, does
/// not run one that is over
/// ([`PendingAlerts::settle`](crate::domain::health::PendingAlerts::settle)).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct HealthRound {
    /// What the alerts of this round ask to be done, in the order of the
    /// resources.
    pub(super) orders: Vec<ReactionOrder>,
    /// The state of each alarm of the rules that were read in this round.
    pub(super) statuses: Vec<(Alarm, AlarmStatus)>,
}

impl Taken {
    fn new(watched: Watched, read: Result<Reading, Lost>) -> Self {
        let (probe, lost) = match read {
            Ok(reading) => (health::Probe::Read(reading), None),
            Err(lost) => (health::Probe::Failed, Some(lost)),
        };
        Self {
            watched,
            probe,
            lost,
        }
    }
}

/// Words a read that gave no reading: a warning when it is the round the
/// resource turned failing, and a line for the debugging otherwise, so a
/// resource that keeps failing does not fill the log once a round.
fn say(loss: &Loss) {
    let name = loss.gauge.name();
    let resource = name.as_str();
    if loss.turned {
        tracing::warn!(
            resource,
            why = ?loss.why,
            "a resource could not be read; its state is left as it was"
        );
    } else {
        tracing::debug!(resource, why = ?loss.why, "a resource still could not be read");
    }
}

/// Judges every taken reading, stores what changed and returns the orders.
fn judge_round(
    tx: &mut dyn StoreTx,
    taken: Vec<Taken>,
    now: Timestamp,
) -> Result<Judged, StoreError> {
    let stored = tx.gauge_states()?;
    let mut kept: Vec<GaugeRecord> = Vec::new();
    for record in &stored {
        let id = record.id();
        let watched = taken
            .iter()
            .map(|taken| &taken.watched)
            .find(|watched| watched.id() == id);
        match record.clone().kept_for(watched) {
            Some(record) => kept.push(record),
            None => tx.delete_gauge_state(&id)?,
        }
    }
    let mut orders = Vec::new();
    let mut statuses = Vec::new();
    let mut losses = Vec::new();
    for Taken {
        watched,
        probe,
        lost,
    } in taken
    {
        let gauge = watched.id();
        let before = kept
            .iter()
            .find(|record| record.id() == gauge)
            .cloned()
            .unwrap_or_else(|| GaugeRecord::new(watched.subject()));
        let checked = before.assess(&probe, now, &watched);
        let known = stored.iter().find(|record| record.id() == gauge);
        if known != Some(&checked.next) {
            tx.put_gauge_state(&checked.next)?;
        }
        for event in &checked.events {
            tx.append_watch_event(event)?;
        }
        orders.extend(checked.order);
        statuses.extend(checked.statuses);
        losses.extend(lost.map(|why| Loss {
            gauge,
            why,
            turned: checked.turned_failing,
        }));
    }
    Ok(Judged {
        orders,
        statuses,
        losses,
    })
}

/// What `health_forget_unreported` does to one stored record.
enum Change {
    Put(GaugeRecord),
    Delete(GaugeId),
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H: Probe, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// Reads one resource, and gives the read up when it takes longer than
    /// `timing.probe_timeout`. The clock's sleep is made only when the read
    /// is not ready at its first poll, and the read is polled first.
    async fn read_within(
        &self,
        read: impl Future<Output = Result<Reading, ProbeError>>,
    ) -> Result<Reading, Lost> {
        let limit = self.settings.timing().probe_timeout();
        tokio::select! {
            biased;
            read = read => read.map_err(Lost::Failed),
            () = async { self.ports.clock.sleep(limit).await } => Err(Lost::TimedOut(limit)),
        }
    }

    /// Lists the process table once, under the same limit as a probe's read.
    async fn list_within(&self) -> Result<Vec<ProcessUsage>, ListingLoss> {
        let limit = self.settings.timing().probe_timeout();
        tokio::select! {
            biased;
            read = self.ports.processes.usage() => read.map_err(|error| ListingLoss::Failed(Arc::new(error))),
            () = async { self.ports.clock.sleep(limit).await } => Err(ListingLoss::TimedOut(limit)),
        }
    }

    /// Takes the stored records over for a new run of the daemon: drops the
    /// shortages and failings an earlier run left unreported
    /// ([`GaugeRecord::resumed`]), so their holding time counts again from
    /// this run's first reading instead of alerting on it alone; replaces a
    /// record judged for another rule than the one written now; and deletes
    /// a record of a resource nobody watches any more. It runs whether or not
    /// a rule is written, so removing the last rule clears its record.
    ///
    /// # Errors
    ///
    /// [`HealthError`] when the store fails.
    pub(super) async fn health_forget_unreported(&self) -> Result<(), HealthError> {
        let watches = self.settings.health().watches();
        let changes: Vec<Change> = self
            .ports
            .store
            .read(|tx| tx.gauge_states())
            .await?
            .into_iter()
            .filter_map(|record| {
                let id = record.id();
                let watched = watches.iter().find(|watched| watched.id() == id);
                match record.clone().kept_for(watched) {
                    None => Some(Change::Delete(id)),
                    Some(kept) => {
                        let resumed = kept.resumed();
                        (resumed != record).then_some(Change::Put(resumed))
                    }
                }
            })
            .collect();
        if changes.is_empty() {
            return Ok(());
        }
        self.ports
            .store
            .write(move |tx| {
                for change in &changes {
                    match change {
                        Change::Put(record) => tx.put_gauge_state(record)?,
                        Change::Delete(gauge) => tx.delete_gauge_state(gauge)?,
                    }
                }
                Ok(())
            })
            .await?;
        Ok(())
    }

    /// Runs one round of the health check: reads each watched resource,
    /// records the alerts, recoveries and probe failures that came of it, and
    /// returns what the alerts ask to be done, in the order of the resources.
    ///
    /// # Errors
    ///
    /// [`HealthError`] when the store fails.
    pub async fn health_tick(&self) -> Result<Vec<ReactionOrder>, HealthError> {
        Ok(self.health_check().await?.orders)
    }

    /// Runs one round as [`health_tick`](Self::health_tick) does, and also says
    /// for each alarm of the rules whether it still asks to be answered
    /// ([`GaugeRecord::assess`] says it; this only hands it on). The daemon
    /// takes both.
    ///
    /// # Errors
    ///
    /// [`HealthError`] when the store fails.
    pub(super) async fn health_check(&self) -> Result<HealthRound, HealthError> {
        let watches = self.settings.health().watches();
        if watches.is_empty() {
            return Ok(HealthRound::default());
        }
        // The process table is listed once for all the groups, and only when
        // some group is watched.
        let listing = if watches.iter().any(|watched| watched.group().is_some()) {
            self.list_within().await
        } else {
            Ok(Vec::new())
        };
        let mut read = Vec::with_capacity(watches.len());
        for watched in watches {
            let reading = match &watched {
                Watched::Disk { path, .. } => Read::Probed(
                    self.read_within(self.ports.probe.disk_free(Path::new(path)))
                        .await,
                ),
                Watched::Memory { .. } => {
                    Read::Probed(self.read_within(self.ports.probe.memory_available()).await)
                }
                Watched::Swap { .. } => {
                    Read::Probed(self.read_within(self.ports.probe.swap_used()).await)
                }
                Watched::Pressure { .. } => {
                    Read::Probed(self.read_within(self.ports.probe.memory_pressure()).await)
                }
                Watched::Processes { group, .. } => Read::Listed(group.clone()),
            };
            read.push((watched, reading));
        }
        let now = self.ports.clock.now();
        let taken: Vec<Taken> = read
            .into_iter()
            .map(|(watched, read)| {
                let reading = match (read, &listing) {
                    (Read::Probed(reading), _) => reading,
                    (Read::Listed(group), Ok(usage)) => Ok(group.measure(usage, now)),
                    (Read::Listed(_), Err(loss)) => Err(loss.lost()),
                };
                Taken::new(watched, reading)
            })
            .collect();
        let judged = self
            .ports
            .store
            .write(move |tx| judge_round(tx, taken, now))
            .await?;
        judged.losses.iter().for_each(say);
        Ok(HealthRound {
            orders: judged.orders,
            statuses: judged.statuses,
        })
    }
}
