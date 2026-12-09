//! The daemon's store: the line, the leases and the holds in its memory, and
//! everything else in the store it wraps.
//!
//! The daemon is the one process that decides on the line. Its live part (the
//! jobs that wait or run, the leases that are held, the holds for a cleaning)
//! is kept here, once, in one mutex; the use cases read and write it through
//! the same [`StoreTx`] they always used, so every decision is the domain's
//! as before. A job and a lease that are written go to the wrapped store as
//! well, which keeps the history `status`, `log` and `history` read.
//!
//! ```text
//!   open(inner)          one read of inner: live_jobs, active_leases ──> the memory (read once, at start)
//!   read(f)              the turn, shared: inner.read: lock the memory ─ f(LiveTx)
//!   write(f)             the turn, alone: inner.write: lock the memory, keep a copy ─ f(LiveTx)
//!                            Err from f or from the commit ──> the memory is put back to the copy
//!
//!   LiveTx               live_jobs, active_leases, cleanings      ── the memory
//!                        job(id), lease(id)                       ── the memory, else inner
//!                        put_job, put_lease                       ── the memory (live in, ended out) and inner
//!                        put_cleaning, delete_cleaning            ── the memory only
//!                        every other method                       ── inner
//! ```
//!
//! # Invariants
//!
//! - After [`LiveStore::open`] the wrapped store's live rows are never read
//!   again for a decision: the memory is what the line is.
//! - The memory and the wrapped store change together: a write whose closure
//!   or commit fails leaves the memory as it was before the write.
//! - Writes are taken one at a time, so a write that is put back is never
//!   mixed with another, and no read runs while a write does: a read never
//!   sees a change whose commit then fails and is put back.
//! - The holds for a cleaning live only here: a daemon that starts holds
//!   none, and the removals that held them ended with the daemon that ran
//!   them.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::app::RunRecord;
use crate::app::ports::{CensusState, Store, StoreError, StoreTx, Which};
use crate::domain::census::{Reported, Snapshot};
use crate::domain::cleanup::{DeclaredKeep, WorkspaceUse};
use crate::domain::event::Event;
use crate::domain::guard::{LeaseLoad, Sighting};
use crate::domain::health::{GaugeId, GaugeRecord, ReactionKey, ReactionRecord, ScheduleName};
use crate::domain::history::{JobFilter, LogFilter, RecordLimit};
use crate::domain::holding::Warnings;
use crate::domain::ids::{JobId, KeepId, LeaseId, OwnerName, OwnerQuery, WorkspaceKey};
use crate::domain::inbox::{Letter, LetterId, Used};
use crate::domain::job::Job;
use crate::domain::lease::Lease;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::Cleaning;
use crate::domain::time::Timestamp;
use crate::domain::watch::{DaemonBeat, Seq, WatchEvent};

/// The live part of the line.
#[derive(Debug, Clone, Default)]
struct LiveState {
    jobs: BTreeMap<JobId, Job>,
    leases: BTreeMap<LeaseId, Lease>,
    cleanings: BTreeMap<WorkspaceKey, Cleaning>,
}

impl LiveState {
    fn put_job(&mut self, job: &Job) {
        if job.ended_at().is_none() {
            self.jobs.insert(job.id(), job.clone());
        } else {
            self.jobs.remove(&job.id());
        }
    }

    fn put_lease(&mut self, lease: &Lease) {
        match lease {
            Lease::Active(active) => {
                self.leases.insert(active.id(), lease.clone());
            }
            Lease::Ended(ended) => {
                self.leases.remove(&ended.id());
            }
        }
    }
}

/// The memory was left broken by a panic while it was held.
#[derive(Debug, thiserror::Error)]
#[error("the daemon's memory of the line was left broken")]
struct Poisoned;

fn lock(state: &Mutex<LiveState>) -> Result<MutexGuard<'_, LiveState>, StoreError> {
    state
        .lock()
        .map_err(|_| StoreError::Query(Box::new(Poisoned)))
}

/// A write method was called on a read.
#[derive(Debug, thiserror::Error)]
#[error("a write was asked of a read transaction")]
struct NotAWrite;

/// The daemon's store: the live part in memory, the rest in `S`.
#[derive(Debug)]
pub struct LiveStore<S> {
    inner: S,
    state: Arc<Mutex<LiveState>>,
    /// A write takes it alone, a read shares it: a read never sees the memory
    /// of a write whose commit has not been confirmed.
    turn: tokio::sync::RwLock<()>,
}

impl<S: Store> LiveStore<S> {
    /// Wraps `inner`, reading its jobs that wait or run and its active leases
    /// once, into the memory.
    ///
    /// # Errors
    ///
    /// [`StoreError`] when `inner` cannot be read.
    pub async fn open(inner: S) -> Result<Self, StoreError> {
        let (jobs, leases) = inner
            .read(|tx| Ok((tx.live_jobs()?, tx.active_leases()?)))
            .await?;
        let mut state = LiveState::default();
        for job in &jobs {
            state.put_job(job);
        }
        for lease in &leases {
            state.put_lease(lease);
        }
        Ok(Self {
            inner,
            state: Arc::new(Mutex::new(state)),
            turn: tokio::sync::RwLock::new(()),
        })
    }
}

impl<S: Store> Store for LiveStore<S> {
    fn read<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        let state = Arc::clone(&self.state);
        async move {
            // A write in progress may still be put back: wait for it to end.
            let _turn = self.turn.read().await;
            self.inner
                .read(move |tx| {
                    let mut guard = lock(&state)?;
                    let live = LiveTx {
                        inner: Inner::Read(tx),
                        state: &mut guard,
                    };
                    f(&live)
                })
                .await
        }
    }

    fn write<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&mut dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        let state = Arc::clone(&self.state);
        let before: Arc<Mutex<Option<LiveState>>> = Arc::new(Mutex::new(None));
        let kept = Arc::clone(&before);
        async move {
            let _turn = self.turn.write().await;
            let written = self
                .inner
                .write(move |tx| {
                    let mut guard = lock(&state)?;
                    if let Ok(mut slot) = kept.lock() {
                        *slot = Some(guard.clone());
                    }
                    let mut live = LiveTx {
                        inner: Inner::Write(tx),
                        state: &mut guard,
                    };
                    f(&mut live)
                })
                .await;
            if written.is_err() {
                let copy = before.lock().ok().and_then(|mut slot| slot.take());
                if let (Some(copy), Ok(mut guard)) = (copy, self.state.lock()) {
                    *guard = copy;
                }
            }
            written
        }
    }
}

/// The transaction of the wrapped store, for reading or for writing.
enum Inner<'a> {
    Read(&'a dyn StoreTx),
    Write(&'a mut dyn StoreTx),
}

/// One transaction: the memory and the wrapped store's transaction.
struct LiveTx<'a> {
    inner: Inner<'a>,
    state: &'a mut LiveState,
}

impl LiveTx<'_> {
    fn r(&self) -> &dyn StoreTx {
        match &self.inner {
            Inner::Read(tx) => *tx,
            Inner::Write(tx) => &**tx,
        }
    }

    fn w(&mut self) -> Result<&mut dyn StoreTx, StoreError> {
        match &mut self.inner {
            Inner::Read(_) => Err(StoreError::Query(Box::new(NotAWrite))),
            Inner::Write(tx) => Ok(&mut **tx),
        }
    }
}

impl StoreTx for LiveTx<'_> {
    fn live_jobs(&self) -> Result<Vec<Job>, StoreError> {
        let mut jobs: Vec<Job> = self.state.jobs.values().cloned().collect();
        jobs.sort_by_key(|job| (job.queued_at(), job.id()));
        Ok(jobs)
    }

    fn active_leases(&self) -> Result<Vec<Lease>, StoreError> {
        let mut leases: Vec<Lease> = self.state.leases.values().cloned().collect();
        leases.sort_by_key(|lease| match lease {
            Lease::Active(active) => (Some(active.granted_at()), active.id()),
            Lease::Ended(ended) => (None, ended.id()),
        });
        Ok(leases)
    }

    fn job(&self, id: JobId) -> Result<Option<Job>, StoreError> {
        match self.state.jobs.get(&id) {
            Some(job) => Ok(Some(job.clone())),
            None => self.r().job(id),
        }
    }

    fn lease(&self, id: LeaseId) -> Result<Option<Lease>, StoreError> {
        match self.state.leases.get(&id) {
            Some(lease) => Ok(Some(lease.clone())),
            None => self.r().lease(id),
        }
    }

    fn jobs_since(
        &self,
        since: Timestamp,
        filter: &JobFilter,
        limit: RecordLimit,
    ) -> Result<Vec<Job>, StoreError> {
        self.r().jobs_since(since, filter, limit)
    }

    fn last_job_of_owner(&self, name: &OwnerQuery) -> Result<Option<Job>, StoreError> {
        self.r().last_job_of_owner(name)
    }

    fn last_ended_job_of_owner(&self, name: &OwnerQuery) -> Result<Option<Job>, StoreError> {
        self.r().last_ended_job_of_owner(name)
    }

    fn job_events_since(
        &self,
        since: Timestamp,
        filter: &LogFilter,
        limit: RecordLimit,
    ) -> Result<Vec<Event>, StoreError> {
        self.r().job_events_since(since, filter, limit)
    }

    fn last_burst_grant(&self) -> Result<Option<Timestamp>, StoreError> {
        self.r().last_burst_grant()
    }

    fn burst_grants(&self, jobs: &BTreeSet<JobId>) -> Result<BTreeSet<JobId>, StoreError> {
        self.r().burst_grants(jobs)
    }

    fn watch_events_since(
        &self,
        since: Timestamp,
        filter: &LogFilter,
        limit: RecordLimit,
    ) -> Result<Vec<(Seq, WatchEvent)>, StoreError> {
        self.r().watch_events_since(since, filter, limit)
    }

    fn watch_event(&self, seq: Seq) -> Result<Option<(Seq, WatchEvent)>, StoreError> {
        self.r().watch_event(seq)
    }

    fn watch_events_after(
        &self,
        seq: Seq,
        limit: usize,
    ) -> Result<Vec<(Seq, WatchEvent)>, StoreError> {
        self.r().watch_events_after(seq, limit)
    }

    fn newest_watch_seq(&self) -> Result<Seq, StoreError> {
        self.r().newest_watch_seq()
    }

    fn addressees_of(
        &self,
        seqs: &[Seq],
    ) -> Result<BTreeMap<Seq, BTreeSet<OwnerName>>, StoreError> {
        self.r().addressees_of(seqs)
    }

    fn owners_who_used(&self, keys: &[WorkspaceKey]) -> Result<Vec<Used>, StoreError> {
        self.r().owners_who_used(keys)
    }

    fn put_letters(
        &mut self,
        seq: Seq,
        owners: &BTreeSet<OwnerName>,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        self.w()?.put_letters(seq, owners, at)
    }

    fn letters(&self, owner: &OwnerQuery, which: Which) -> Result<Vec<Letter>, StoreError> {
        self.r().letters(owner, which)
    }

    fn mark_read(&mut self, ids: &[LetterId], at: Timestamp) -> Result<(), StoreError> {
        self.w()?.mark_read(ids, at)
    }

    fn unread(&self, owner: &OwnerQuery) -> Result<u64, StoreError> {
        self.r().unread(owner)
    }

    fn push_cursor(&self) -> Result<Option<Seq>, StoreError> {
        self.r().push_cursor()
    }

    fn put_push_cursor(&mut self, seq: Seq) -> Result<(), StoreError> {
        self.w()?.put_push_cursor(seq)
    }

    fn delete_push_cursor(&mut self) -> Result<(), StoreError> {
        self.w()?.delete_push_cursor()
    }

    fn put_job(&mut self, job: &Job) -> Result<(), StoreError> {
        self.w()?.put_job(job)?;
        self.state.put_job(job);
        Ok(())
    }

    fn put_lease(&mut self, lease: &Lease) -> Result<(), StoreError> {
        self.w()?.put_lease(lease)?;
        self.state.put_lease(lease);
        Ok(())
    }

    fn append_event(&mut self, event: &Event) -> Result<(), StoreError> {
        self.w()?.append_event(event)
    }

    fn append_watch_event(&mut self, event: &WatchEvent) -> Result<Seq, StoreError> {
        self.w()?.append_watch_event(event)
    }

    fn put_daemon_beat(&mut self, beat: &DaemonBeat) -> Result<(), StoreError> {
        self.w()?.put_daemon_beat(beat)
    }

    fn daemon_beat(&self) -> Result<Option<DaemonBeat>, StoreError> {
        self.r().daemon_beat()
    }

    fn put_daemon_run(&mut self, run: &RunRecord) -> Result<(), StoreError> {
        self.w()?.put_daemon_run(run)
    }

    fn daemon_run(&self) -> Result<Option<RunRecord>, StoreError> {
        self.r().daemon_run()
    }

    fn known_workspaces(&self) -> Result<Vec<WorkspaceKey>, StoreError> {
        self.r().known_workspaces()
    }

    fn workspace_uses(&self) -> Result<Vec<WorkspaceUse>, StoreError> {
        self.r().workspace_uses()
    }

    fn lease_uses(&self) -> Result<Vec<WorkspaceUse>, StoreError> {
        self.r().lease_uses()
    }

    fn cleanings(&self) -> Result<Vec<Cleaning>, StoreError> {
        Ok(self.state.cleanings.values().cloned().collect())
    }

    fn put_cleaning(&mut self, cleaning: &Cleaning) -> Result<(), StoreError> {
        self.w()?;
        self.state
            .cleanings
            .insert(cleaning.target().clone(), cleaning.clone());
        Ok(())
    }

    fn delete_cleaning(&mut self, target: &WorkspaceKey) -> Result<(), StoreError> {
        self.w()?;
        self.state.cleanings.remove(target);
        Ok(())
    }

    fn live_sightings(&self) -> Result<Vec<Sighting>, StoreError> {
        self.r().live_sightings()
    }

    fn latest_sighting_of(
        &self,
        process: &ProcessIdentity,
    ) -> Result<Option<Sighting>, StoreError> {
        self.r().latest_sighting_of(process)
    }

    fn recent_sightings(&self, limit: usize) -> Result<Vec<Sighting>, StoreError> {
        self.r().recent_sightings(limit)
    }

    fn put_sighting(&mut self, sighting: &Sighting) -> Result<(), StoreError> {
        self.w()?.put_sighting(sighting)
    }

    fn delete_sighting(&mut self, process: &ProcessIdentity) -> Result<(), StoreError> {
        self.w()?.delete_sighting(process)
    }

    fn forget_cleared_sightings_beyond(&mut self, keep: usize) -> Result<(), StoreError> {
        self.w()?.forget_cleared_sightings_beyond(keep)
    }

    fn lease_load(&self, lease: LeaseId) -> Result<Option<LeaseLoad>, StoreError> {
        self.r().lease_load(lease)
    }

    fn put_lease_load(&mut self, load: &LeaseLoad) -> Result<(), StoreError> {
        self.w()?.put_lease_load(load)
    }

    fn forget_loads_of_inactive_leases(&mut self) -> Result<(), StoreError> {
        self.w()?.forget_loads_of_inactive_leases()
    }

    fn lease_loads(&self) -> Result<Vec<LeaseLoad>, StoreError> {
        self.r().lease_loads()
    }

    fn gauge_states(&self) -> Result<Vec<GaugeRecord>, StoreError> {
        self.r().gauge_states()
    }

    fn put_gauge_state(&mut self, record: &GaugeRecord) -> Result<(), StoreError> {
        self.w()?.put_gauge_state(record)
    }

    fn delete_gauge_state(&mut self, gauge: &GaugeId) -> Result<(), StoreError> {
        self.w()?.delete_gauge_state(gauge)
    }

    fn reaction_run(&self, key: &ReactionKey) -> Result<Option<ReactionRecord>, StoreError> {
        self.r().reaction_run(key)
    }

    fn reaction_runs(&self) -> Result<Vec<(ReactionKey, ReactionRecord)>, StoreError> {
        self.r().reaction_runs()
    }

    fn put_reaction_run(
        &mut self,
        key: &ReactionKey,
        record: &ReactionRecord,
    ) -> Result<(), StoreError> {
        self.w()?.put_reaction_run(key, record)
    }

    fn schedules(&self) -> Result<Vec<(ScheduleName, Timestamp)>, StoreError> {
        self.r().schedules()
    }

    fn put_schedule(
        &mut self,
        name: &ScheduleName,
        first_seen_at: Timestamp,
    ) -> Result<(), StoreError> {
        self.w()?.put_schedule(name, first_seen_at)
    }

    fn keeps(&self) -> Result<Vec<DeclaredKeep>, StoreError> {
        self.r().keeps()
    }

    fn put_keep(&mut self, keep: &DeclaredKeep) -> Result<(), StoreError> {
        self.w()?.put_keep(keep)
    }

    fn delete_keep(&mut self, id: KeepId) -> Result<(), StoreError> {
        self.w()?.delete_keep(id)
    }

    fn census_state(&self) -> Result<CensusState, StoreError> {
        self.r().census_state()
    }

    fn put_census(
        &mut self,
        snapshot: &Snapshot,
        reported: &Reported,
        warnings: &Warnings,
    ) -> Result<(), StoreError> {
        self.w()?.put_census(snapshot, reported, warnings)
    }
}
