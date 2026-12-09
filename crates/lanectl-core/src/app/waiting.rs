//! Getting into the line for a slot, and waiting there.
//!
//! `run` and `acquire` share this path; they differ only in what they do with
//! the slot once they have it. The path runs where the line is held: in the
//! daemon, which runs [`App::line_for`] for each command that asks it (the
//! command's signal is the `stop` of the wait), or in an `App` with no daemon
//! to ask. `take_line` is the one place that chooses.
//!
//! ```text
//!   enter_line / enter_or_refuse       one write: reclaim ─> enqueue ─> try_grant ─> outlook
//!        │ Granted ─────────────────────────────────────────────────────────────> Waited::Granted
//!        │ outlook Never: cancel(Unservable) in the same write ─────────────────> Waited::Unservable / Entered::Unservable
//!        │ Waiting, outlook MayEnd
//!        │      enter_line: Narration::next ─> Voice ─> JobWaiting event (Began) in the same write,
//!        │                  the voice said after the write            ─> Joined::Waiting
//!        │      enter_or_refuse: cancel(NoWait) in the same write ──────────────> Entered::Refused
//!        ▼
//!   loop ── pause ── select { Signals::next, Clock::sleep(min(poll, time left)) }
//!        │      signal ─────────────┐
//!        │      time left is zero ──┴─> stop_waiting: one write: reclaim ─> keep_waiting ─> cancel
//!        │                                     └─> Waited::Cancelled { end, last } | Waited::Gone
//!        │      poll interval passed
//!        ▼
//!   poll write: reclaim ─> keep_waiting ─┬─ Queued ─> try_grant ─┬─ Granted ──> Waited::Granted
//!                                        │                       └─ Waiting ─> Narration::next ─> Voice
//!                                        │                                      (+ JobWaiting event) ─> say, loop again
//!                                        │                       └─ outlook Never: cancel(Unservable) ─> Waited::Unservable
//!                                        └─ Dropped / NotFound ─> Waited::Gone
//!                        store busy ─────> PollStep::Busy: nothing said, the narration kept, loop again
//! ```
//!
//! # Invariants
//!
//! - The deadline is a [`Deadline`] made once, by
//!   [`WaitLimit::deadline`](crate::domain::queue::WaitLimit::deadline), from
//!   the steady clock's reading when the wait began
//!   ([`Clock::steady_now`](super::ports::Clock::steady_now)), which never
//!   steps: a step of the wall clock neither ends the wait before its limit
//!   nor makes it longer. Each pass asks it how long to
//!   sleep, so a pause that ends early (a signal, a short poll interval) never
//!   extends the wait. A wait with no deadline is never over by time: the pause
//!   sleeps one poll interval, and the wait ends only by a slot, a signal, a
//!   position that cannot change, or its removal from the line.
//! - The first write goes through `Queue::enqueue` and `Waiter::try_grant`, so
//!   every job is queued before it is granted, and a refused `acquire` leaves
//!   `JobQueued` and `JobCancelled` in the record.
//! - Whether a wait can end is read from [`LinePosition::outlook`] at every
//!   write that places the job: right after the placement, by a call that
//!   waits and by one that does not, and at every poll (a hold on the
//!   workspace can give way to a class no lane runs). A position that can
//!   never change is cancelled with [`CancelReason::Unservable`] in that same
//!   write and is never left in the line, so neither a wait nor a refusal is
//!   ever made of it.
//! - What a wait says, and whether it is recorded, is decided by
//!   [`Narration::next`] and [`Voice::record`](crate::domain::queue::Voice::record)
//!   alone. This module hands the position to the narration inside the write
//!   that read it, adds the event the voice names to that same write, and says
//!   the voice only once the write has committed, so a rolled back write
//!   neither speaks nor moves the narration.
//! - Every later write asks `Queue::keep_waiting` first. A wait that another
//!   process dropped is reported as gone and is never overwritten by a
//!   cancellation, whatever stopped the caller.
//! - A poll write that finds the store busy does not end the wait: it warns,
//!   says nothing, keeps the narration and the last position it had, and the
//!   next poll tries again; the deadline does not move. Any other store
//!   failure of a poll is returned to the caller.
//! - The write that stops waiting is never retried. Whatever its result, the
//!   caller stops: a failed write leaves a wait that the next reclaim removes.

use super::context::App;
use super::error::{AcquireError, RunError};
use super::ports::{
    Clock, LanesError, LineAnswer, LineAsk, LineWait, ProcessTable, Signals, Store, StoreError,
    StoreTx, WaitNote, WaitNotices,
};
use super::reclaim::Scope;
use super::report::{WaitEnd, WaiterGone};
use crate::domain::event::Event;
use crate::domain::ids::{JobId, LeaseId};
use crate::domain::job::{CancelReason, Job, JobSpec};
use crate::domain::lease::{ActiveLease, Lease, LeaseTerms};
use crate::domain::owner::Owner;
use crate::domain::queue::{
    Deadline, Enqueued, GrantDecision, LinePosition, Narration, Queue, Voice, WaitLimit,
    WaitOutlook, Waiter, WaiterLookup,
};
use crate::domain::time::{Span, Timestamp};

/// A job that is to get into the line, with the lease it will hold.
#[derive(Debug, Clone)]
pub(super) struct Entry {
    pub(super) spec: JobSpec,
    pub(super) holder: Owner,
    pub(super) terms: LeaseTerms,
    pub(super) job_id: JobId,
    pub(super) lease_id: LeaseId,
}

/// What one poll write found out about a job that is in the line.
#[derive(Debug)]
pub(super) enum PollStep {
    Granted(ActiveLease),
    /// Still in the line, here.
    Waiting(LinePosition),
    /// No slot can come by waiting any more; the job was cancelled in the
    /// write.
    Unservable(LinePosition),
    /// The store was busy, so nothing was read: where the job stands is not
    /// known, and nothing is made up for it.
    Busy,
    Gone(WaiterGone),
}

/// What entering the line for a wait found.
#[derive(Debug)]
pub(super) enum Joined {
    Granted(ActiveLease),
    /// In the line; what the wait has said so far.
    Waiting {
        position: LinePosition,
        narration: Narration,
    },
    /// No slot can come by waiting; the job was cancelled in the write.
    Unservable(LinePosition),
}

/// The result of entering the line without being willing to wait.
#[derive(Debug)]
pub(super) enum Entered {
    Granted(ActiveLease),
    Refused {
        ahead: usize,
        reason: crate::domain::queue::WaitReason,
    },
    /// No slot can come by waiting, so this is not a refusal for now.
    Unservable(LinePosition),
}

/// How a wait for a slot ended.
#[derive(Debug)]
pub(super) enum Waited {
    Granted(ActiveLease),
    Cancelled { end: WaitEnd, last: LinePosition },
    Unservable(LinePosition),
    Gone(WaiterGone),
}

/// How a pause between two polls ended.
pub(super) enum Pause {
    /// The poll interval passed.
    Elapsed,
    /// The wait is over, by time or by a signal.
    Over(WaitEnd),
}

fn cancel_reason(end: WaitEnd) -> CancelReason {
    match end {
        WaitEnd::Timeout => CancelReason::WaitTimeout,
        WaitEnd::Signal(signal) => CancelReason::Signal(signal),
    }
}

/// How long a call is willing to wait: the limit it was given, else the
/// setting's seconds.
pub(super) fn wait_limit(limit: Option<WaitLimit>, setting: Span) -> WaitLimit {
    limit.unwrap_or(WaitLimit::Within(setting))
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

/// A new job after `try_grant`: granted, still in the line, or taken out of it
/// because waiting cannot give it a slot.
enum Placed<'q> {
    Granted(ActiveLease),
    Waiting {
        waiter: Waiter<'q>,
        position: LinePosition,
    },
    Unservable(LinePosition),
}

/// Queues the job and asks for its slot, storing what happened. The outlook of
/// the position is read here and, for a job already in the line, in
/// `grant_or_keep`.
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
        } => {
            let position = LinePosition::new(ahead, reason);
            match position.outlook() {
                WaitOutlook::MayEnd => Ok(Placed::Waiting { waiter, position }),
                WaitOutlook::Never => {
                    let cancelled = waiter.cancel(now, CancelReason::Unservable);
                    tx.put_job(&cancelled.job)?;
                    tx.append_event(&cancelled.event)?;
                    Ok(Placed::Unservable(position))
                }
            }
        }
    }
}

/// What a wait says at one position: asks the narration, and adds the event the
/// voice names to the write that read the position.
fn narrate(
    tx: &mut dyn StoreTx,
    narration: &mut Narration,
    job: JobId,
    position: &LinePosition,
    now: Timestamp,
) -> Result<Voice, StoreError> {
    let voice = narration.next(position, now);
    if let Some(waiting) = voice.record() {
        tx.append_event(&Event::JobWaiting {
            job,
            at: now,
            waiting,
        })?;
    }
    Ok(voice)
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
        GrantDecision::Waiting {
            waiter,
            ahead,
            reason,
        } => {
            let position = LinePosition::new(ahead, reason);
            match position.outlook() {
                WaitOutlook::MayEnd => {
                    tx.put_job(waiter.job())?;
                    Ok(PollStep::Waiting(position))
                }
                // A reason that could end (a hold on the workspace) can give
                // way to one that cannot (no lane runs the class): the job is
                // taken out of the line then, as at its placement.
                WaitOutlook::Never => {
                    let cancelled = waiter.cancel(now, CancelReason::Unservable);
                    tx.put_job(&cancelled.job)?;
                    tx.append_event(&cancelled.event)?;
                    Ok(PollStep::Unservable(position))
                }
            }
        }
    }
}

/// What one poll write returns: where the job stands, the narration moved by
/// it, and what that said.
#[derive(Debug)]
struct Polled {
    step: PollStep,
    narration: Narration,
    voice: Voice,
}

fn say(notices: &dyn WaitNotices, voice: Voice) {
    if !voice.is_quiet() {
        notices.say(&WaitNote::Voice(voice));
    }
}

/// Why a call for a slot failed: the store of this process, or the daemon it
/// asked.
#[derive(Debug)]
pub(super) enum LineFailure {
    Store(StoreError),
    Daemon(LanesError),
}

impl From<LineFailure> for RunError {
    fn from(failure: LineFailure) -> Self {
        match failure {
            LineFailure::Store(error) => Self::Store(error),
            LineFailure::Daemon(error) => Self::Daemon(error),
        }
    }
}

impl From<LineFailure> for AcquireError {
    fn from(failure: LineFailure) -> Self {
        match failure {
            LineFailure::Store(error) => Self::Store(error),
            LineFailure::Daemon(error) => Self::Daemon(error),
        }
    }
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G: Signals, W, H, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// Enters the line with `ask` and waits there when it waits: through the
    /// daemon when this `App` is its client, else on this store, stopped by
    /// this process's own signals.
    pub(super) async fn take_line(
        &self,
        ask: LineAsk,
        notices: &dyn WaitNotices,
    ) -> Result<LineAnswer, LineFailure> {
        match &self.lanes {
            Some(lanes) => lanes
                .line(ask, notices, Box::pin(self.ports.signals.next()))
                .await
                .map_err(LineFailure::Daemon),
            None => self
                .line_for(ask, notices, &self.ports.signals)
                .await
                .map_err(LineFailure::Store),
        }
    }
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// Enters the line with `ask` on this store and, when the call waits,
    /// waits there until it has a slot, its limit is over, `stop` gives a
    /// signal or its place is removed. The deadline of the wait is made here,
    /// when the line is entered. What the wait says goes to `notices`.
    ///
    /// The daemon calls this for each command that asks it for a slot, with
    /// the command's signal as `stop`; a command with no daemon calls it with
    /// its own.
    ///
    /// # Errors
    ///
    /// [`StoreError`] when the first write fails, or a poll write fails for a
    /// reason other than the store being busy.
    pub async fn line_for(
        &self,
        ask: LineAsk,
        notices: &dyn WaitNotices,
        stop: &impl Signals,
    ) -> Result<LineAnswer, StoreError> {
        let entry = Entry {
            spec: ask.spec,
            holder: ask.holder,
            terms: ask.terms,
            job_id: ask.job,
            lease_id: ask.lease,
        };
        let limit = match ask.wait {
            LineWait::NoWait => {
                return Ok(match self.enter_or_refuse(&entry).await? {
                    Entered::Granted(lease) => LineAnswer::Granted(lease.id()),
                    Entered::Refused { ahead, reason } => LineAnswer::Refused { ahead, reason },
                    Entered::Unservable(position) => LineAnswer::Unservable(position),
                });
            }
            LineWait::Until(limit) => limit,
        };
        // On the steady clock: a step of the wall clock does not end the wait early.
        let deadline = limit.deadline(self.ports.clock.steady_now());
        let first = self.enter_line(&entry, notices).await?;
        Ok(
            match self
                .wait_in_line(&entry, first, deadline, notices, stop)
                .await?
            {
                Waited::Granted(lease) => LineAnswer::Granted(lease.id()),
                Waited::Cancelled { end, last } => LineAnswer::Cancelled { end, last },
                Waited::Unservable(position) => LineAnswer::Unservable(position),
                Waited::Gone(gone) => LineAnswer::Gone(gone),
            },
        )
    }

    /// Reclaims, queues the job and asks for its slot in one write. A job that
    /// gets no slot stays in the line, and says why; one that waiting cannot
    /// help is cancelled in the write.
    pub(super) async fn enter_line(
        &self,
        entry: &Entry,
        notices: &dyn WaitNotices,
    ) -> Result<Joined, StoreError> {
        let reclaim = self.reclaimed().await?;
        let entry = entry.clone();
        let narration = Narration::new(self.settings.timing().wait_notice_every());
        let (joined, voice) = self
            .ports
            .store
            .write(move |tx| {
                let now = reclaim.now;
                let job = entry.job_id;
                let mut narration = narration;
                let mut queue = reclaim.apply(tx, Scope::default())?;
                Ok(match place_new(tx, &mut queue, entry, now)? {
                    Placed::Granted(lease) => (Joined::Granted(lease), Voice::Quiet),
                    Placed::Unservable(position) => (Joined::Unservable(position), Voice::Quiet),
                    Placed::Waiting { position, .. } => {
                        let voice = narrate(tx, &mut narration, job, &position, now)?;
                        (
                            Joined::Waiting {
                                position,
                                narration,
                            },
                            voice,
                        )
                    }
                })
            })
            .await?;
        say(notices, voice);
        Ok(joined)
    }

    /// Like [`enter_line`](Self::enter_line), but a job that gets no slot is
    /// cancelled in the same write, so it does not stay in the line, and says
    /// nothing: it does not wait.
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
                    Placed::Unservable(position) => Ok(Entered::Unservable(position)),
                    Placed::Waiting { waiter, position } => {
                        let cancelled = waiter.cancel(now, CancelReason::NoWait);
                        tx.put_job(&cancelled.job)?;
                        tx.append_event(&cancelled.event)?;
                        Ok(Entered::Refused {
                            ahead: position.ahead,
                            reason: position.reason,
                        })
                    }
                }
            })
            .await
    }

    /// Waits in the line, after `joined`, until the job gets its slot, the
    /// `deadline` passes, `stop` gives a signal or the wait is found removed.
    pub(super) async fn wait_in_line(
        &self,
        entry: &Entry,
        joined: Joined,
        deadline: Deadline,
        notices: &dyn WaitNotices,
        stop: &impl Signals,
    ) -> Result<Waited, StoreError> {
        let (mut last, mut narration) = match joined {
            Joined::Granted(lease) => return Ok(Waited::Granted(lease)),
            Joined::Unservable(position) => return Ok(Waited::Unservable(position)),
            Joined::Waiting {
                position,
                narration,
            } => (position, narration),
        };
        loop {
            if let Pause::Over(end) = self.pause(deadline, stop).await {
                return Ok(self.stop_waiting(entry.job_id, end, last).await);
            }
            let polled = self.poll(entry, &narration).await?;
            match polled.step {
                PollStep::Granted(lease) => {
                    say(notices, polled.voice);
                    return Ok(Waited::Granted(lease));
                }
                PollStep::Gone(gone) => return Ok(Waited::Gone(gone)),
                PollStep::Unservable(position) => return Ok(Waited::Unservable(position)),
                PollStep::Waiting(position) => {
                    last = position;
                    narration = polled.narration;
                    say(notices, polled.voice);
                }
                PollStep::Busy => {}
            }
        }
    }

    /// Sleeps until the next poll, unless the time is up or `stop` gives a
    /// signal. A wait with no deadline is never up: it sleeps one poll
    /// interval. `deadline` is on the steady clock ([`Clock::steady_now`]).
    pub(super) async fn pause(&self, deadline: Deadline, stop: &impl Signals) -> Pause {
        let poll = self.settings.timing().poll_interval();
        let Some(nap) = deadline.nap(self.ports.clock.steady_now(), poll) else {
            return Pause::Over(WaitEnd::Timeout);
        };
        tokio::select! {
            biased;
            signal = stop.next() => Pause::Over(WaitEnd::Signal(signal)),
            () = self.ports.clock.sleep(nap) => Pause::Elapsed,
        }
    }

    /// One poll. A busy store is not the end of the wait, and moves nothing.
    async fn poll(&self, entry: &Entry, narration: &Narration) -> Result<Polled, StoreError> {
        match self.poll_once(entry, narration.clone()).await {
            Err(StoreError::Busy(source)) => {
                tracing::warn!(job = %entry.job_id, ?source, "the store was busy; polling again");
                Ok(Polled {
                    step: PollStep::Busy,
                    narration: narration.clone(),
                    voice: Voice::Quiet,
                })
            }
            other => other,
        }
    }

    async fn poll_once(&self, entry: &Entry, narration: Narration) -> Result<Polled, StoreError> {
        let reclaim = self.reclaimed().await?;
        let entry = entry.clone();
        self.ports
            .store
            .write(move |tx| {
                let now = reclaim.now;
                let job = entry.job_id;
                let mut narration = narration;
                let mut queue = reclaim.apply(tx, Scope::job(job))?;
                let step = match waiter_or_gone(queue.keep_waiting(job, now)) {
                    Ok(waiter) => grant_or_keep(tx, waiter, entry, now)?,
                    Err(gone) => PollStep::Gone(gone),
                };
                let voice = match &step {
                    PollStep::Waiting(position) => narrate(tx, &mut narration, job, position, now)?,
                    PollStep::Granted(_) => narration.granted(now),
                    PollStep::Unservable(_) | PollStep::Busy | PollStep::Gone(_) => Voice::Quiet,
                };
                Ok(Polled {
                    step,
                    narration,
                    voice,
                })
            })
            .await
    }

    /// Stops waiting for `end`. A failed write is a warning: the caller stops
    /// anyway.
    async fn stop_waiting(&self, job_id: JobId, end: WaitEnd, last: LinePosition) -> Waited {
        match self.cancel_write(job_id, end, last.clone()).await {
            Ok(waited) => waited,
            Err(error) => {
                tracing::warn!(job = %job_id, ?error, "the wait could not be cancelled in the store");
                Waited::Cancelled { end, last }
            }
        }
    }

    async fn cancel_write(
        &self,
        job_id: JobId,
        end: WaitEnd,
        last: LinePosition,
    ) -> Result<Waited, StoreError> {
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
                        Ok(Waited::Cancelled { end, last })
                    }
                    Err(gone) => Ok(Waited::Gone(gone)),
                }
            })
            .await
    }
}
