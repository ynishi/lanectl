//! `wait`: follow other jobs until they end.
//!
//! It takes no slot and writes nothing. It reads the jobs it follows as the
//! next writing command would find them, once at the start and then at every
//! poll, and ends when they have ended, the time is up, or a signal comes.
//!
//! ```text
//!   wait ─ deadline = WaitLimit::deadline(now)        (the limit given, else `timing.wait_timeout`)
//!        ─ first read ── reclaimed() ─> one read: preview ─ the jobs named ─ Reaped::settle
//!              │ Watched::begin
//!              │   Unknown ──────────────> WatchReport::Unknown
//!              │   NothingLive(job) ─────> WatchReport::NothingLive
//!              │   Watching(set) ─ say Watching { live }
//!              ▼
//!        loop ─ pause ─ select { Signals::next, Clock::sleep(min(poll, time left)) }   (shared with `waiting`)
//!              │   signal / time is up ──> WatchReport::Stopped { end, live }
//!              │   poll interval passed
//!              ▼
//!             reclaimed() ─> one read: preview ─ each job of the set by id ─ Reaped::settle
//!              │ WatchSet::step
//!              │   Live(n) ── Reminder::due ─> say StillWatching { live: n, waited }
//!              │   Ended(jobs) ──────────────> WatchReport::Ended
//! ```
//!
//! # Invariants
//!
//! - Nothing is written: not the jobs it follows, and not what the reaping it
//!   previews would end. A job whose owner has died is shown as ended
//!   ([`Reaped::settle`](crate::domain::queue::Reaped::settle)) before anything
//!   has written that; the next writing command writes it.
//! - Whether the jobs are alive is the reap's, previewed in the same read as
//!   the jobs are read (`Reclaim::preview`), exactly as `status` previews it.
//!   This module does not build a job's state by hand.
//! - Whether there is anything to follow is [`Watched::begin`], and whether
//!   what is followed has ended is [`WatchSet::step`]. The set is fixed at the
//!   start: a job queued later under the same owner is not followed, and the
//!   jobs of the set are read by id from then on.
//! - When to say that the wait goes on is [`Reminder::due`], the same decision
//!   a wait for a slot asks.
//! - The deadline is made once, at the start of the call; a wait with no limit
//!   has no deadline and ends only when what it follows has ended or a signal
//!   comes.
//! - A lease whose job is not in the store, and a job of the set that is gone,
//!   are [`StoreError::Corrupt`]: the store never loses a job.
//! - A read that finds the store busy does not end the wait, the first one
//!   included: it warns and reads again after a poll interval, and the deadline
//!   does not move. When the time is up (or a signal comes) before the first
//!   read has worked, the wait ends with the store's busy error: how many jobs
//!   are alive is not known, so no `Stopped` is made up.

use std::fmt;

use super::context::App;
use super::error::WatchError;
use super::history::HistoryRow;
use super::ports::{Clock, ProcessTable, Signals, Store, StoreError, WaitNote, WaitNotices};
use super::report::WaitEnd;
use super::waiting::{Pause, wait_limit};
use crate::domain::ids::{JobId, LeaseId};
use crate::domain::job::{Job, JobCourse};
use crate::domain::lease::Lease;
use crate::domain::queue::{Deadline, Reminder, WaitLimit};
use crate::domain::time::Timestamp;
use crate::domain::watched::{Begun, WatchSet, WatchStep, Watched};

/// What `wait` is asked to follow, and for how long.
#[derive(Debug, Clone)]
pub struct WatchRequest {
    /// What to follow.
    pub watched: Watched,
    /// How long to follow it; `timing.wait_timeout` when `None`.
    pub wait_timeout: Option<WaitLimit>,
}

/// How a `wait` ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::large_enum_variant,
    reason = "one value is made for each call of `wait`; a box would only hide the job"
)]
pub enum WatchReport {
    /// The store has no record of what was named.
    Unknown,
    /// The store has a record of it, and every job in it had ended when the wait
    /// began, so there was nothing to wait for: the last job of the record.
    NothingLive(HistoryRow),
    /// Every job that was followed ended; the one queued first first.
    Ended(Vec<HistoryRow>),
    /// The wait stopped before they ended.
    Stopped {
        /// Why: the time ran out, or a signal came.
        end: WaitEnd,
        /// How many of the jobs followed had not ended when it stopped.
        live: usize,
    },
}

/// The jobs a poll found, as the next writing command would find them, and the
/// time it found them at.
struct Found {
    jobs: Vec<Job>,
    now: Timestamp,
}

/// Why a read of the jobs followed found a record that cannot be.
#[derive(Debug)]
enum Missing {
    /// The lease is in the store and its job is not.
    JobOfLease { lease: LeaseId, job: JobId },
    /// A job that was followed is not in the store any more.
    Job(JobId),
}

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::JobOfLease { lease, job } => {
                write!(
                    f,
                    "lease {lease} was granted to job {job}, which is not stored"
                )
            }
            Self::Job(job) => write!(f, "job {job} is not stored any more"),
        }
    }
}

impl std::error::Error for Missing {}

fn corrupt(missing: Missing) -> StoreError {
    StoreError::Corrupt(Box::new(missing))
}

fn job_of(lease: &Lease) -> JobId {
    match lease {
        Lease::Active(active) => active.job(),
        Lease::Ended(ended) => ended.job(),
    }
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G: Signals, W, H, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// Follows what `request` names until it has ended, saying to `notices`
    /// that it does and, now and then, that it still does. Writes nothing.
    ///
    /// # Errors
    ///
    /// [`WatchError`] when the store fails, or holds a lease without its job.
    pub async fn wait(
        &self,
        request: WatchRequest,
        notices: &dyn WaitNotices,
    ) -> Result<WatchReport, WatchError> {
        let timing = *self.settings.timing();
        let deadline = wait_limit(request.wait_timeout, timing.wait_timeout())
            .deadline(self.ports.clock.now());
        let found = loop {
            match self.find_watched(&request.watched).await {
                Err(WatchError::Store(StoreError::Busy(source))) => {
                    tracing::warn!(?source, "the store was busy; reading again");
                    // Nothing is known of the jobs, so a wait that is over
                    // before they are read has no count to stop with: it is
                    // the store's failure.
                    if let Pause::Over(_) = self.pause(deadline).await {
                        return Err(WatchError::Store(StoreError::Busy(source)));
                    }
                }
                other => break other?,
            }
        };
        let set = match request.watched.begin(&found.jobs) {
            Begun::Unknown => return Ok(WatchReport::Unknown),
            Begun::NothingLive(job) => {
                return Ok(WatchReport::NothingLive(HistoryRow {
                    course: JobCourse::of(&job, found.now),
                    job,
                }));
            }
            Begun::Watching(set) => set,
        };
        notices.say(&WaitNote::Watching { live: set.len() });
        let reminder = Reminder::new(timing.wait_notice_every(), found.now);
        self.follow(&set, deadline, reminder, notices).await
    }

    /// Polls the jobs of `set` until they have ended, the time is up or a
    /// signal comes.
    async fn follow(
        &self,
        set: &WatchSet,
        deadline: Deadline,
        mut reminder: Reminder,
        notices: &dyn WaitNotices,
    ) -> Result<WatchReport, WatchError> {
        let mut live = set.len();
        loop {
            if let Pause::Over(end) = self.pause(deadline).await {
                return Ok(WatchReport::Stopped { end, live });
            }
            let found = match self.find_set(set).await {
                Err(StoreError::Busy(source)) => {
                    tracing::warn!(?source, "the store was busy; polling again");
                    continue;
                }
                other => other?,
            };
            match set.step(&found.jobs) {
                WatchStep::Ended(jobs) => {
                    let rows = jobs
                        .into_iter()
                        .map(|job| HistoryRow {
                            course: JobCourse::of(&job, found.now),
                            job,
                        })
                        .collect();
                    return Ok(WatchReport::Ended(rows));
                }
                WatchStep::Live(now_live) => {
                    live = now_live;
                    if let Some(waited) = reminder.due(found.now) {
                        notices.say(&WaitNote::StillWatching { live, waited });
                    }
                }
            }
        }
    }

    /// The jobs `watched` names, as the next writing command would find them.
    async fn find_watched(&self, watched: &Watched) -> Result<Found, WatchError> {
        let watched = watched.clone();
        Ok(self
            .found(move |tx| match &watched {
                Watched::Job(id) => Ok(tx.job(*id)?.into_iter().collect()),
                Watched::Lease(id) => match tx.lease(*id)? {
                    None => Ok(Vec::new()),
                    Some(lease) => {
                        let job = job_of(&lease);
                        match tx.job(job)? {
                            Some(found) => Ok(vec![found]),
                            None => Err(corrupt(Missing::JobOfLease { lease: *id, job })),
                        }
                    }
                },
                Watched::Owner(name) => {
                    let mut jobs: Vec<Job> = tx
                        .live_jobs()?
                        .into_iter()
                        .filter(|job| name.matches(job.owner().name()))
                        .collect();
                    jobs.extend(tx.last_job_of_owner(name)?);
                    Ok(jobs)
                }
            })
            .await?)
    }

    /// The jobs of `set`, by id, as the next writing command would find them.
    async fn find_set(&self, set: &WatchSet) -> Result<Found, StoreError> {
        let ids: Vec<JobId> = set.ids().collect();
        self.found(move |tx| {
            ids.iter()
                .map(|id| tx.job(*id)?.ok_or_else(|| corrupt(Missing::Job(*id))))
                .collect()
        })
        .await
    }

    /// Reclaims in the way of `status` (the observing outside any
    /// transaction, then the reaping previewed in one read) and reads the jobs
    /// with `read` in that same read, so they and the reaping are of one
    /// moment. The jobs come back settled.
    async fn found(
        &self,
        read: impl FnOnce(&dyn super::ports::StoreTx) -> Result<Vec<Job>, StoreError> + Send + 'static,
    ) -> Result<Found, StoreError> {
        self.reading_reaped(move |tx, now, reaped| {
            Ok(Found {
                jobs: reaped.settle(read(tx)?),
                now,
            })
        })
        .await
    }
}
