//! Reclaiming the slots and places of owners that are gone, in three steps.
//!
//! A process cannot be observed inside a store transaction, so the observing is
//! done between two transactions:
//!
//! ```text
//!   1. Store::read      Queue::owners_to_observe()        which processes matter
//!   2. ProcessTable::observe(identities)                  what each one is doing now
//!   3. Store::write     Queue::new ─> Queue::reap ─> write what was reaped
//!                       └──> the use case's own transitions on the reaped queue
//! ```
//!
//! Every use case that writes starts with these steps, and the polling write of
//! a waiting job repeats them, so a slot whose owner died is free for the next
//! caller. The daemon's round runs them too, so the slot is free without any
//! caller. [`App::status`](super::App::status) runs the same steps and the same
//! `Queue::reap`, and writes nothing; it also reads the daemon's beat in step 1
//! and has its process observed in step 2, because a process is never looked at
//! inside a transaction. The guard's round runs them as well, and reads what
//! else it needs of the store (the workspaces lanectl knows, the sightings it
//! follows) in the same transaction as step 1; the listing of the process table
//! and the working directories are read after step 2, still outside any
//! transaction, and step 3 is the one write of the round.
//!
//! # Invariants
//!
//! - The decision of what to reclaim is [`Queue::reap`] alone; this module loads
//!   the queue, calls it and stores the jobs, leases and events it returns, and
//!   forgets the holds for a cleaning it ended.
//! - Every queue this module loads holds the cleanings that are stored, so a
//!   use case that places a job sees a workspace held for a cleaning, and one
//!   that reaps ends a hold whose holder is gone or whose time is up.
//! - A lease or a wait that appeared between step 1 and step 3 is not in the
//!   observations, so it counts as not observed and is judged on its deadline,
//!   never as dead.
//! - A write that reclaims stores what it reclaimed in the same transaction as
//!   the transitions that follow, so another caller sees both or neither.
//! - The queue a write builds holds the jobs and leases that are live, plus the
//!   one job and the one lease the use case names, in whatever state they are
//!   in, so the domain can answer for an id that has ended.
//! - When some lane has a burst, the queue of step 3 (and of a preview) is
//!   told the burst gate in the same transaction: the headroom of the stored
//!   memory and swap records ([`Headroom::of`], with the daemon's tick as the
//!   health interval) and the last grant above a capacity
//!   ([`StoreTx::last_burst_grant`]). So a grant above a capacity is decided
//!   on what is stored at that moment, and two callers cannot both take the
//!   one the gate allows. Nothing here stops a job that runs.

use std::collections::HashMap;

use super::context::App;
use super::ports::{Clock, ProcessTable, Store, StoreError, StoreTx};
use crate::domain::RestoreError;
use crate::domain::health::Watched;
use crate::domain::ids::{JobId, LeaseId};
use crate::domain::lane::Lane;
use crate::domain::lease::Lease;
use crate::domain::owner::{OwnerObservation, ProcessIdentity};
use crate::domain::queue::{BurstGate, Headroom, Queue, ReapTiming, Reaped};
use crate::domain::time::{Span, Timestamp};
use crate::domain::watch::{DaemonBeat, DaemonState};

/// The job and the lease a use case asks the queue about by id.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Scope {
    pub(super) job: Option<JobId>,
    pub(super) lease: Option<LeaseId>,
}

impl Scope {
    pub(super) fn job(job: JobId) -> Self {
        Self {
            job: Some(job),
            lease: None,
        }
    }

    pub(super) fn lease(lease: LeaseId) -> Self {
        Self {
            job: None,
            lease: Some(lease),
        }
    }
}

fn corrupt(error: RestoreError) -> StoreError {
    StoreError::Corrupt(Box::new(error))
}

fn lease_id(lease: &Lease) -> LeaseId {
    match lease {
        Lease::Active(active) => active.id(),
        Lease::Ended(ended) => ended.id(),
    }
}

/// Builds the queue of one transaction from what the store holds.
pub(super) fn load_queue(
    tx: &dyn StoreTx,
    lanes: Vec<Lane>,
    scope: Scope,
) -> Result<Queue, StoreError> {
    let mut jobs = tx.live_jobs()?;
    if let Some(id) = scope.job
        && !jobs.iter().any(|job| job.id() == id)
        && let Some(job) = tx.job(id)?
    {
        jobs.push(job);
    }
    let mut leases = tx.active_leases()?;
    if let Some(id) = scope.lease
        && !leases.iter().any(|lease| lease_id(lease) == id)
        && let Some(lease) = tx.lease(id)?
    {
        leases.push(lease);
    }
    let queue = Queue::new(lanes, jobs, leases).map_err(corrupt)?;
    Ok(queue.with_cleanings(tx.cleanings()?))
}

/// Stores the jobs, ended leases and events a reap returned, and forgets the
/// holds it ended.
fn record_reaped(tx: &mut dyn StoreTx, reaped: &Reaped) -> Result<(), StoreError> {
    for job in &reaped.jobs {
        tx.put_job(job)?;
    }
    for lease in &reaped.leases {
        tx.put_lease(&Lease::Ended(lease.clone()))?;
    }
    for event in &reaped.events {
        tx.append_event(event)?;
    }
    for (cleaning, _) in &reaped.cleanings {
        tx.delete_cleaning(cleaning.target())?;
    }
    Ok(())
}

/// What the settings say about slots above a capacity: the rules of the
/// health check (of which the memory and the swap count), how often it reads,
/// and how long after one such slot the next waits.
#[derive(Debug)]
struct BurstInputs {
    watched: Vec<Watched>,
    interval: Span,
    settle: Span,
}

impl BurstInputs {
    /// The burst gate at `now`: the headroom of the stored gauge records and
    /// the last grant above a capacity, both read in `tx`.
    fn gate(&self, tx: &dyn StoreTx, now: Timestamp) -> Result<BurstGate, StoreError> {
        let records = tx.gauge_states()?;
        let headroom = Headroom::of(&self.watched, &records, now, self.interval);
        Ok(BurstGate::new(
            headroom,
            tx.last_burst_grant()?,
            self.settle,
        ))
    }
}

/// The queue of one transaction as [`load_queue`] builds it, told the burst
/// gate at `now` when some lane has a burst. A queue whose lanes have none is
/// told nothing and reads nothing more: no lane has room above its capacity,
/// so the gate would not change a placement.
fn load_told(
    tx: &dyn StoreTx,
    lanes: Vec<Lane>,
    burst: &BurstInputs,
    now: Timestamp,
    scope: Scope,
) -> Result<Queue, StoreError> {
    let any_burst = lanes.iter().any(|lane| !lane.bursts().is_empty());
    let queue = load_queue(tx, lanes, scope)?;
    if !any_burst {
        return Ok(queue);
    }
    Ok(queue.with_burst(burst.gate(tx, now)?))
}

/// What a write needs to reclaim before it does its own work: the observations
/// of steps 1 and 2, and the time they were made for.
#[derive(Debug)]
pub(super) struct Reclaim {
    lanes: Vec<Lane>,
    timing: ReapTiming,
    burst: BurstInputs,
    observations: HashMap<ProcessIdentity, OwnerObservation>,
    pub(super) now: Timestamp,
}

impl Reclaim {
    /// Step 3: builds the queue, reaps it and stores what was reaped. Returns
    /// the queue as it is after the reaping.
    pub(super) fn apply(self, tx: &mut dyn StoreTx, scope: Scope) -> Result<Queue, StoreError> {
        let mut queue = load_told(tx, self.lanes, &self.burst, self.now, scope)?;
        let reaped = queue.reap(self.now, &self.observations, self.timing);
        record_reaped(tx, &reaped)?;
        Ok(queue)
    }

    /// The same reaping without storing it, for a read transaction. Returns the
    /// queue after the reaping and what was reaped.
    pub(super) fn preview(self, tx: &dyn StoreTx) -> Result<(Queue, Reaped), StoreError> {
        let mut queue = load_told(tx, self.lanes, &self.burst, self.now, Scope::default())?;
        let reaped = queue.reap(self.now, &self.observations, self.timing);
        Ok((queue, reaped))
    }
}

impl Reclaim {
    /// Whether the daemon of `beat` is running, by the processes observed in
    /// steps 1 and 2. The beat's process is observed there only when the
    /// caller asked for it ([`App::reclaimed_with_beat`]); otherwise it counts
    /// as not observed, which is [`DaemonState::Unknown`].
    pub(super) fn daemon_state(&self, beat: &DaemonBeat) -> DaemonState {
        beat.state(&self.observations)
    }
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// Steps 1 and 2: reads the processes that matter and observes them.
    pub(super) async fn reclaimed(&self) -> Result<Reclaim, StoreError> {
        Ok(self.observed(false).await?.0)
    }

    /// Steps 1 and 2 as [`App::reclaimed`], and the daemon's beat read in the
    /// same transaction, its process observed together with the others.
    pub(super) async fn reclaimed_with_beat(
        &self,
    ) -> Result<(Reclaim, Option<DaemonBeat>), StoreError> {
        self.observed(true).await
    }

    /// Steps 1 and 2 as [`App::reclaimed`], and `extra` run in the same read
    /// transaction, so a use case that needs more of the store before it
    /// looks at processes reads it in the one transaction of step 1.
    pub(super) async fn reclaimed_reading<V: Send + 'static>(
        &self,
        extra: impl FnOnce(&dyn StoreTx) -> Result<V, StoreError> + Send + 'static,
    ) -> Result<(Reclaim, V), StoreError> {
        let (reclaim, _, read) = self.observed_with(false, extra).await?;
        Ok((reclaim, read))
    }

    /// What a command that writes nothing reads, as `status` reads it: steps 1
    /// and 2, and then one read in which the reaping is previewed and `read` is
    /// given the transaction, the time of the reaping and what it ended. What
    /// `read` returns is of the same moment as the reaping, so a job it reads
    /// can be put through [`Reaped::settle`] and seen as the next writing
    /// command would find it. Nothing is written.
    pub(super) async fn reading_reaped<V: Send + 'static>(
        &self,
        read: impl FnOnce(&dyn StoreTx, Timestamp, &Reaped) -> Result<V, StoreError> + Send + 'static,
    ) -> Result<V, StoreError> {
        let reclaim = self.reclaimed().await?;
        self.ports
            .store
            .read(move |tx| {
                let now = reclaim.now;
                let (_, reaped) = reclaim.preview(tx)?;
                read(tx, now, &reaped)
            })
            .await
    }

    async fn observed(&self, with_beat: bool) -> Result<(Reclaim, Option<DaemonBeat>), StoreError> {
        let (reclaim, beat, ()) = self.observed_with(with_beat, |_| Ok(())).await?;
        Ok((reclaim, beat))
    }

    async fn observed_with<V: Send + 'static>(
        &self,
        with_beat: bool,
        extra: impl FnOnce(&dyn StoreTx) -> Result<V, StoreError> + Send + 'static,
    ) -> Result<(Reclaim, Option<DaemonBeat>, V), StoreError> {
        let lanes = self.settings.lanes().to_vec();
        let for_read = lanes.clone();
        let (mut owners, beat, read) = self
            .ports
            .store
            .read(move |tx| {
                let owners = load_queue(tx, for_read, Scope::default())?.owners_to_observe();
                let beat = if with_beat { tx.daemon_beat()? } else { None };
                Ok((owners, beat, extra(tx)?))
            })
            .await?;
        if let Some(beat) = &beat {
            owners.extend(beat.holder().evidence().identities().copied());
        }
        let observations = self.ports.processes.observe(&owners).await;
        let timing = self.settings.timing();
        let reclaim = Reclaim {
            lanes,
            timing: timing.reap_timing(),
            burst: BurstInputs {
                watched: self.settings.health().watches(),
                // The health check reads in the daemon's slow loop, once a
                // tick.
                interval: timing.daemon_tick(),
                settle: timing.burst_settle(),
            },
            observations,
            now: self.ports.clock.now(),
        };
        Ok((reclaim, beat, read))
    }
}
