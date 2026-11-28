//! Getting into the line for a slot, and waiting there.
//!
//! `run` and `acquire` share this path; they differ only in what they do with
//! the slot once they have it.
//!
//! ```text
//!   enter_line / enter_or_refuse       one write: reclaim ─> enqueue ─> try_grant
//!        │ Granted ───────────────────────────────────────────────────────────> Waited::Granted
//!        │ Waiting (enter_or_refuse: cancel(NoWait) in the same write ──> Entered::Refused)
//!        ▼
//!   loop ── pause ── select { Signals::next, Clock::sleep(min(poll, time left)) }
//!        │      signal ─────────────┐
//!        │      time left is zero ──┴─> stop_waiting: one write: reclaim ─> keep_waiting ─> cancel
//!        │                                     └─> Waited::Cancelled | Waited::Gone
//!        │      poll interval passed
//!        ▼
//!   poll write: reclaim ─> keep_waiting ─┬─ Queued ─> try_grant ─┬─ Granted ──> Waited::Granted
//!                                        │                       └─ Waiting ──> loop again
//!                                        └─ Dropped / NotFound ─> Waited::Gone
//! ```
//!
//! # Invariants
//!
//! - The deadline is a [`Timestamp`] made once, from the clock's reading when
//!   the wait began. Each pass computes the time left from it, so a pause that
//!   ends early (a signal, a short poll interval) never extends the wait.
//! - The first write goes through `Queue::enqueue` and `Waiter::try_grant`, so
//!   every job is queued before it is granted, and a refused `acquire` leaves
//!   `JobQueued` and `JobCancelled` in the record.
//! - Every later write asks `Queue::keep_waiting` first. A wait that another
//!   process dropped is reported as gone and is never overwritten by a
//!   cancellation, whatever stopped the caller.
//! - A poll write that finds the store busy does not end the wait: it warns and
//!   the next poll tries again, and the deadline does not move. Any other store
//!   failure of a poll is returned to the caller.
//! - The write that stops waiting is never retried. Whatever its result, the
//!   caller stops: a failed write leaves a wait that the next reclaim removes.

use super::context::App;
use super::ports::{Clock, ProcessTable, Signals, Store, StoreError, StoreTx};
use super::reclaim::Scope;
use super::report::{WaitEnd, WaiterGone};
use crate::domain::event::Event;
use crate::domain::ids::{JobId, LeaseId};
use crate::domain::job::{CancelReason, Job, JobSpec};
use crate::domain::lease::{ActiveLease, Lease, LeaseTerms};
use crate::domain::owner::Owner;
use crate::domain::queue::{Enqueued, GrantDecision, Queue, WaitReason, Waiter, WaiterLookup};
use crate::domain::time::Timestamp;

/// A job that is to get into the line, with the lease it will hold.
#[derive(Debug, Clone)]
pub(super) struct Entry {
    pub(super) spec: JobSpec,
    pub(super) holder: Owner,
    pub(super) terms: LeaseTerms,
    pub(super) job_id: JobId,
    pub(super) lease_id: LeaseId,
}

/// What one write found out about a job that is in or entering the line.
#[derive(Debug)]
pub(super) enum PollStep {
    Granted(ActiveLease),
    Waiting,
    Gone(WaiterGone),
}

/// The result of entering the line without being willing to wait.
#[derive(Debug)]
pub(super) enum Entered {
    Granted(ActiveLease),
    Refused { ahead: usize, reason: WaitReason },
}

/// How a wait for a slot ended.
#[derive(Debug)]
pub(super) enum Waited {
    Granted(ActiveLease),
    Cancelled(WaitEnd),
    Gone(WaiterGone),
}

enum Pause {
    Elapsed,
    Over(WaitEnd),
}

fn cancel_reason(end: WaitEnd) -> CancelReason {
    match end {
        WaitEnd::Timeout => CancelReason::WaitTimeout,
        WaitEnd::Signal(signal) => CancelReason::Signal(signal),
    }
}

fn waiter_or_gone(lookup: WaiterLookup<'_>) -> Result<Waiter<'_>, WaiterGone> {
    match lookup {
        WaiterLookup::Queued(waiter) => Ok(waiter),
        WaiterLookup::Dropped(reason) => Err(WaiterGone::Dropped(reason)),
        WaiterLookup::NotFound => Err(WaiterGone::NotFound),
    }
}

fn record_grant(
    tx: &mut dyn StoreTx,
    job: &Job,
    lease: &ActiveLease,
    event: &Event,
) -> Result<(), StoreError> {
    tx.put_job(job)?;
    tx.put_lease(&Lease::Active(lease.clone()))?;
    tx.append_event(event)
}

/// A new job after `try_grant`: either granted, or still in the line.
enum Placed<'q> {
    Granted(ActiveLease),
    Waiting {
        waiter: Waiter<'q>,
        ahead: usize,
        reason: WaitReason,
    },
}

/// Queues the job and asks for its slot, storing what happened.
fn place_new<'q>(
    tx: &mut dyn StoreTx,
    queue: &'q mut Queue,
    entry: Entry,
    now: Timestamp,
) -> Result<Placed<'q>, StoreError> {
    let Enqueued { waiter, job, event } = queue.enqueue(entry.spec, entry.job_id, now);
    tx.put_job(&job)?;
    tx.append_event(&event)?;
    match waiter.try_grant(entry.lease_id, now, entry.holder, entry.terms) {
        GrantDecision::Granted { job, lease, event } => {
            record_grant(tx, &job, &lease, &event)?;
            Ok(Placed::Granted(lease))
        }
        GrantDecision::Waiting {
            waiter,
            ahead,
            reason,
        } => Ok(Placed::Waiting {
            waiter,
            ahead,
            reason,
        }),
    }
}

/// A job that is in the line: asks for its slot, or records that it is still
/// waiting.
fn grant_or_keep(
    tx: &mut dyn StoreTx,
    waiter: Waiter<'_>,
    entry: Entry,
    now: Timestamp,
) -> Result<PollStep, StoreError> {
    match waiter.try_grant(entry.lease_id, now, entry.holder, entry.terms) {
        GrantDecision::Granted { job, lease, event } => {
            record_grant(tx, &job, &lease, &event)?;
            Ok(PollStep::Granted(lease))
        }
        GrantDecision::Waiting { waiter, .. } => {
            tx.put_job(waiter.job())?;
            Ok(PollStep::Waiting)
        }
    }
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G: Signals, W, H, L, K>
    App<S, C, I, P, R, G, W, H, L, K>
{
    /// Reclaims, queues the job and asks for its slot in one write. A job that
    /// gets no slot stays in the line.
    pub(super) async fn enter_line(&self, entry: &Entry) -> Result<PollStep, StoreError> {
        let reclaim = self.reclaimed().await?;
        let entry = entry.clone();
        self.ports
            .store
            .write(move |tx| {
                let now = reclaim.now;
                let mut queue = reclaim.apply(tx, Scope::default())?;
                Ok(match place_new(tx, &mut queue, entry, now)? {
                    Placed::Granted(lease) => PollStep::Granted(lease),
                    Placed::Waiting { .. } => PollStep::Waiting,
                })
            })
            .await
    }

    /// Like [`enter_line`](Self::enter_line), but a job that gets no slot is
    /// cancelled in the same write, so it does not stay in the line.
    pub(super) async fn enter_or_refuse(&self, entry: &Entry) -> Result<Entered, StoreError> {
        let reclaim = self.reclaimed().await?;
        let entry = entry.clone();
        self.ports
            .store
            .write(move |tx| {
                let now = reclaim.now;
                let mut queue = reclaim.apply(tx, Scope::default())?;
                match place_new(tx, &mut queue, entry, now)? {
                    Placed::Granted(lease) => Ok(Entered::Granted(lease)),
                    Placed::Waiting {
                        waiter,
                        ahead,
                        reason,
                    } => {
                        let cancelled = waiter.cancel(now, CancelReason::NoWait);
                        tx.put_job(&cancelled.job)?;
                        tx.append_event(&cancelled.event)?;
                        Ok(Entered::Refused { ahead, reason })
                    }
                }
            })
            .await
    }

    /// Waits in the line, after `first`, until the job gets its slot, the
    /// `deadline` passes, a signal arrives or the wait is found removed.
    pub(super) async fn wait_in_line(
        &self,
        entry: &Entry,
        first: PollStep,
        deadline: Timestamp,
    ) -> Result<Waited, StoreError> {
        let mut step = first;
        loop {
            match step {
                PollStep::Granted(lease) => return Ok(Waited::Granted(lease)),
                PollStep::Gone(gone) => return Ok(Waited::Gone(gone)),
                PollStep::Waiting => {}
            }
            if let Pause::Over(end) = self.pause(deadline).await {
                return Ok(self.stop_waiting(entry.job_id, end).await);
            }
            step = self.poll(entry).await?;
        }
    }

    /// Sleeps until the next poll, unless the time is up or a signal comes.
    async fn pause(&self, deadline: Timestamp) -> Pause {
        let left = deadline.since(self.ports.clock.now());
        if left.as_micros() == 0 {
            return Pause::Over(WaitEnd::Timeout);
        }
        let nap = left.min(self.settings.timing().poll_interval());
        tokio::select! {
            biased;
            signal = self.ports.signals.next() => Pause::Over(WaitEnd::Signal(signal)),
            () = self.ports.clock.sleep(nap) => Pause::Elapsed,
        }
    }

    /// One poll. A busy store is not the end of the wait.
    async fn poll(&self, entry: &Entry) -> Result<PollStep, StoreError> {
        match self.poll_once(entry).await {
            Err(StoreError::Busy(source)) => {
                tracing::warn!(job = %entry.job_id, ?source, "the store was busy; polling again");
                Ok(PollStep::Waiting)
            }
            other => other,
        }
    }

    async fn poll_once(&self, entry: &Entry) -> Result<PollStep, StoreError> {
        let reclaim = self.reclaimed().await?;
        let entry = entry.clone();
        self.ports
            .store
            .write(move |tx| {
                let now = reclaim.now;
                let mut queue = reclaim.apply(tx, Scope::job(entry.job_id))?;
                match waiter_or_gone(queue.keep_waiting(entry.job_id, now)) {
                    Ok(waiter) => grant_or_keep(tx, waiter, entry, now),
                    Err(gone) => Ok(PollStep::Gone(gone)),
                }
            })
            .await
    }

    /// Stops waiting for `end`. A failed write is a warning: the caller stops
    /// anyway.
    async fn stop_waiting(&self, job_id: JobId, end: WaitEnd) -> Waited {
        match self.cancel_write(job_id, end).await {
            Ok(waited) => waited,
            Err(error) => {
                tracing::warn!(job = %job_id, ?error, "the wait could not be cancelled in the store");
                Waited::Cancelled(end)
            }
        }
    }

    async fn cancel_write(&self, job_id: JobId, end: WaitEnd) -> Result<Waited, StoreError> {
        let reclaim = self.reclaimed().await?;
        self.ports
            .store
            .write(move |tx| {
                let now = reclaim.now;
                let mut queue = reclaim.apply(tx, Scope::job(job_id))?;
                match waiter_or_gone(queue.keep_waiting(job_id, now)) {
                    Ok(waiter) => {
                        let cancelled = waiter.cancel(now, cancel_reason(end));
                        tx.put_job(&cancelled.job)?;
                        tx.append_event(&cancelled.event)?;
                        Ok(Waited::Cancelled(end))
                    }
                    Err(gone) => Ok(Waited::Gone(gone)),
                }
            })
            .await
    }
}
