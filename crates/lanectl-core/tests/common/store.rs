//! A store that keeps domain values in memory, with failures a test can plant.
//! Besides jobs, leases and events it keeps the daemon's watch events and beat.
//!
//! A write works on a copy of the data and keeps it only when the closure
//! returns `Ok`, as a transaction does. A failure can be planted for the nth
//! write: either before the closure runs (the store was busy) or after it ran
//! (the commit failed), and a hook can run after the nth write.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use lanectl_core::app::ports::{Store, StoreError, StoreTx};
use lanectl_core::domain::event::Event;
use lanectl_core::domain::ids::{JobId, LeaseId};
use lanectl_core::domain::job::{Job, JobState};
use lanectl_core::domain::lane::Lane;
use lanectl_core::domain::lease::Lease;
use lanectl_core::domain::owner::{OwnerObservation, ProcessIdentity};
use lanectl_core::domain::queue::{Queue, ReapTiming};
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::{DaemonBeat, WatchEvent};

#[derive(Clone, Default)]
struct Data {
    jobs: BTreeMap<JobId, Job>,
    leases: BTreeMap<LeaseId, Lease>,
    events: Vec<Event>,
    watch_events: Vec<WatchEvent>,
    beat: Option<DaemonBeat>,
}

/// How a planted failure looks to the caller.
#[derive(Clone, Copy, Debug)]
pub enum Failure {
    /// Another process held the store past its timeout.
    Busy,
    /// A query failed.
    Query,
    /// The commit failed.
    Commit,
}

impl Failure {
    fn error(self) -> StoreError {
        let source = "planted by the test".into();
        match self {
            Self::Busy => StoreError::Busy(source),
            Self::Query => StoreError::Query(source),
            Self::Commit => StoreError::Commit(source),
        }
    }
}

struct Planted {
    nth: usize,
    failure: Failure,
    after_run: bool,
}

type Hook = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct State {
    data: Data,
    reads: usize,
    writes: usize,
    failing_writes: Vec<Planted>,
    failing_reads: Vec<(usize, Failure)>,
    hooks: Vec<(usize, Hook)>,
}

/// The store the use cases run on in a test.
#[derive(Clone, Default)]
pub struct MemoryStore(Arc<Mutex<State>>);

struct Tx {
    data: Data,
}

impl StoreTx for Tx {
    fn live_jobs(&self) -> Result<Vec<Job>, StoreError> {
        Ok(self
            .data
            .jobs
            .values()
            .filter(|job| {
                matches!(
                    job.state(),
                    JobState::Queued { .. } | JobState::Running { .. }
                )
            })
            .cloned()
            .collect())
    }

    fn active_leases(&self) -> Result<Vec<Lease>, StoreError> {
        Ok(self
            .data
            .leases
            .values()
            .filter(|lease| matches!(lease, Lease::Active(_)))
            .cloned()
            .collect())
    }

    fn job(&self, id: JobId) -> Result<Option<Job>, StoreError> {
        Ok(self.data.jobs.get(&id).cloned())
    }

    fn lease(&self, id: LeaseId) -> Result<Option<Lease>, StoreError> {
        Ok(self.data.leases.get(&id).cloned())
    }

    fn put_job(&mut self, job: &Job) -> Result<(), StoreError> {
        self.data.jobs.insert(job.id(), job.clone());
        Ok(())
    }

    fn put_lease(&mut self, lease: &Lease) -> Result<(), StoreError> {
        let id = match lease {
            Lease::Active(active) => active.id(),
            Lease::Ended(ended) => ended.id(),
        };
        self.data.leases.insert(id, lease.clone());
        Ok(())
    }

    fn append_event(&mut self, event: &Event) -> Result<(), StoreError> {
        self.data.events.push(event.clone());
        Ok(())
    }

    fn append_watch_event(&mut self, event: &WatchEvent) -> Result<(), StoreError> {
        self.data.watch_events.push(*event);
        Ok(())
    }

    fn put_daemon_beat(&mut self, beat: &DaemonBeat) -> Result<(), StoreError> {
        self.data.beat = Some(beat.clone());
        Ok(())
    }

    fn daemon_beat(&self) -> Result<Option<DaemonBeat>, StoreError> {
        Ok(self.data.beat.clone())
    }
}

impl MemoryStore {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// Fails the nth write (counting from 1) before its closure runs.
    pub fn fail_write(&self, nth: usize, failure: Failure) {
        self.state().failing_writes.push(Planted {
            nth,
            failure,
            after_run: false,
        });
    }

    /// Fails the nth write after its closure ran, so nothing is kept.
    pub fn fail_write_after_run(&self, nth: usize, failure: Failure) {
        self.state().failing_writes.push(Planted {
            nth,
            failure,
            after_run: true,
        });
    }

    /// Fails the nth read (counting from 1).
    pub fn fail_read(&self, nth: usize, failure: Failure) {
        self.state().failing_reads.push((nth, failure));
    }

    /// Runs `hook` once, after the nth write has finished.
    pub fn after_write(&self, nth: usize, hook: impl FnOnce() + Send + 'static) {
        self.state().hooks.push((nth, Box::new(hook)));
    }

    /// How many writes were asked for.
    pub fn writes(&self) -> usize {
        self.state().writes
    }

    /// Every job, in id order.
    pub fn jobs(&self) -> Vec<Job> {
        self.state().data.jobs.values().cloned().collect()
    }

    /// Every lease, in id order.
    pub fn leases(&self) -> Vec<Lease> {
        self.state().data.leases.values().cloned().collect()
    }

    /// Every event, in the order it was appended.
    pub fn events(&self) -> Vec<Event> {
        self.state().data.events.clone()
    }

    /// Every watch event of the daemon, in the order it was appended.
    pub fn watch_events(&self) -> Vec<WatchEvent> {
        self.state().data.watch_events.clone()
    }

    /// The daemon's beat, or `None` when no daemon wrote one.
    pub fn daemon_beat(&self) -> Option<DaemonBeat> {
        self.state().data.beat.clone()
    }

    /// The job with this id.
    pub fn job(&self, id: JobId) -> Option<Job> {
        self.state().data.jobs.get(&id).cloned()
    }

    /// The lease with this id.
    pub fn lease(&self, id: LeaseId) -> Option<Lease> {
        self.state().data.leases.get(&id).cloned()
    }

    /// Forgets every job and lease, as a store that lost its rows would.
    pub fn forget_jobs_and_leases(&self) {
        let mut state = self.state();
        state.data.jobs.clear();
        state.data.leases.clear();
    }

    /// Everything the store holds, to compare before and after a call.
    pub fn snapshot(&self) -> (Vec<Job>, Vec<Lease>, Vec<Event>) {
        (self.jobs(), self.leases(), self.events())
    }

    /// Reclaims, as another process would between two calls of the use case
    /// under test: every process of every holder and waiting owner is gone.
    pub fn reclaim_everything(&self, lanes: Vec<Lane>, now: Timestamp) {
        let mut state = self.state();
        let jobs = state.data.jobs.values().cloned().collect();
        let leases = state.data.leases.values().cloned().collect();
        let mut queue = Queue::new(lanes, jobs, leases).unwrap();
        let gone: HashMap<ProcessIdentity, OwnerObservation> = queue
            .owners_to_observe()
            .into_iter()
            .map(|identity| (identity, OwnerObservation::Absent))
            .collect();
        let reaped = queue.reap(now, &gone, ReapTiming::new(Span::from_secs(30)));
        for job in &reaped.jobs {
            state.data.jobs.insert(job.id(), job.clone());
        }
        for lease in &reaped.leases {
            state
                .data
                .leases
                .insert(lease.id(), Lease::Ended(lease.clone()));
        }
        state.data.events.extend(reaped.events.iter().cloned());
    }

    fn run_write<F, R>(&self, f: F) -> Result<R, StoreError>
    where
        F: FnOnce(&mut dyn StoreTx) -> Result<R, StoreError>,
    {
        let (nth, planted, copy) = {
            let mut state = self.state();
            state.writes += 1;
            let nth = state.writes;
            let position = state.failing_writes.iter().position(|p| p.nth == nth);
            let planted = position.map(|at| state.failing_writes.remove(at));
            (nth, planted, state.data.clone())
        };
        let result = match planted {
            Some(Planted {
                failure,
                after_run: false,
                ..
            }) => Err(failure.error()),
            planted => {
                let mut tx = Tx { data: copy };
                match (f(&mut tx), planted) {
                    (Ok(_), Some(planted)) => Err(planted.failure.error()),
                    (Ok(value), None) => {
                        self.state().data = tx.data;
                        Ok(value)
                    }
                    (Err(error), _) => Err(error),
                }
            }
        };
        self.run_hooks(nth);
        result
    }

    fn run_hooks(&self, nth: usize) {
        let due: Vec<Hook> = {
            let mut state = self.state();
            let (due, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut state.hooks)
                .into_iter()
                .partition(|(at, _)| *at == nth);
            state.hooks = kept;
            due.into_iter().map(|(_, hook)| hook).collect()
        };
        due.into_iter().for_each(|hook| hook());
    }
}

impl Store for MemoryStore {
    fn read<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        let result = {
            let mut state = self.state();
            state.reads += 1;
            let nth = state.reads;
            match state.failing_reads.iter().position(|(at, _)| *at == nth) {
                Some(position) => Err(state.failing_reads.remove(position).1.error()),
                None => f(&Tx {
                    data: state.data.clone(),
                }),
            }
        };
        std::future::ready(result)
    }

    fn write<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&mut dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        std::future::ready(self.run_write(f))
    }
}
