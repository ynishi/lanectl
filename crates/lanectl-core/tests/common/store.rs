//! A store that keeps domain values in memory, with failures a test can plant.
//! Besides jobs, leases and events it keeps the daemon's watch events, beat and run,
//! what the guard follows (sightings and the load of each lease), what the
//! health check follows (one record per watched resource) and what the
//! reactions of an alert keep (one record per reaction run under terms).
//!
//! A write works on a copy of the data and keeps it only when the closure
//! returns `Ok`, as a transaction does. A failure can be planted for the nth
//! write: either before the closure runs or after it ran (the files could not
//! be written), and a hook can run after the nth write.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use lanectl_core::app::ports::{Store, StoreError, StoreTx, Which};
use lanectl_core::domain::cleanup::{DeclaredKeep, WorkspaceUse};
use lanectl_core::domain::event::Event;
use lanectl_core::domain::guard::{LeaseLoad, Sighting, Standing};
use lanectl_core::domain::health::{
    DiskSlot, FreePoint, GaugeId, GaugeRecord, ReactionKey, ReactionRecord, ScheduleName,
};
use lanectl_core::domain::history::{JobFilter, LogFilter, RecordLimit};
use lanectl_core::domain::ids::{JobId, KeepId, LeaseId, OwnerName, OwnerQuery, WorkspaceKey};
use lanectl_core::domain::inbox::{Letter, LetterId, Read, Used};
use lanectl_core::domain::job::{Job, JobState};
use lanectl_core::domain::lane::{Lane, Slot};
use lanectl_core::domain::lease::Lease;
use lanectl_core::domain::owner::{OwnerObservation, ProcessIdentity};
use lanectl_core::domain::queue::{Cleaning, Queue, ReapTiming};
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::{DaemonBeat, DaemonRun, Seq, WatchEvent};

#[derive(Clone, Default)]
struct Data {
    jobs: BTreeMap<JobId, Job>,
    leases: BTreeMap<LeaseId, Lease>,
    events: Vec<Event>,
    watch_events: Vec<WatchEvent>,
    beat: Option<DaemonBeat>,
    run: Option<DaemonRun>,
    sightings: Vec<Sighting>,
    loads: BTreeMap<LeaseId, LeaseLoad>,
    gauges: BTreeMap<GaugeId, GaugeRecord>,
    reaction_runs: BTreeMap<ReactionKey, ReactionRecord>,
    schedules: BTreeMap<ScheduleName, Timestamp>,
    cleanings: BTreeMap<WorkspaceKey, Cleaning>,
    keeps: BTreeMap<KeepId, DeclaredKeep>,
    letters: Vec<Letter>,
    push_cursor: Option<Seq>,
    free: Vec<FreePoint>,
}

/// The place of the watch event at `index` of the list, as the real store
/// numbers them: from 1, in the order they were appended.
fn seq_of(index: usize) -> Seq {
    Seq::new(i64::try_from(index + 1).unwrap_or(i64::MAX))
}

/// The index in the list of the watch event at `seq`, if there can be one.
fn index_of(seq: Seq) -> Option<usize> {
    usize::try_from(seq.get()).ok()?.checked_sub(1)
}

impl Data {
    /// The keeps in the order the real store reads them: by path, then owner.
    fn keeps_in_order(&self) -> Vec<DeclaredKeep> {
        let mut keeps: Vec<DeclaredKeep> = self.keeps.values().cloned().collect();
        keeps.sort_by(|a, b| (&a.path, &a.owner).cmp(&(&b.path, &b.owner)));
        keeps
    }

    /// Stores a keep as the real store does: one row for each path and owner,
    /// and one for each id.
    fn put_keep(&mut self, keep: &DeclaredKeep) {
        self.keeps
            .retain(|_, kept| (&kept.path, &kept.owner) != (&keep.path, &keep.owner));
        self.keeps.insert(keep.id, keep.clone());
    }
}

/// How a planted failure looks to the caller.
#[derive(Clone, Copy, Debug)]
pub enum Failure {
    /// A read or a write inside the transaction failed.
    Query,
    /// What the write changed could not be written to the files.
    Write,
}

impl Failure {
    fn error(self) -> StoreError {
        let source = "planted by the test".into();
        match self {
            Self::Query => StoreError::Query(source),
            Self::Write => StoreError::Write(source),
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

    fn jobs_since(
        &self,
        since: Timestamp,
        filter: &JobFilter,
        limit: RecordLimit,
    ) -> Result<Vec<Job>, StoreError> {
        let mut jobs: Vec<Job> = self
            .data
            .jobs
            .values()
            .filter(|job| job.ended_at().is_some_and(|at| at >= since) && filter.admits(job))
            .cloned()
            .collect();
        jobs.sort_by_key(|job| Reverse((job.ended_at(), job.id())));
        jobs.truncate(limit.get());
        Ok(jobs)
    }

    fn last_job_of_owner(&self, name: &OwnerQuery) -> Result<Option<Job>, StoreError> {
        Ok(self
            .data
            .jobs
            .values()
            .filter(|job| name.matches(job.owner().name()))
            .max_by_key(|job| (job.queued_at(), job.id()))
            .cloned())
    }

    fn last_ended_job_of_owner(&self, name: &OwnerQuery) -> Result<Option<Job>, StoreError> {
        Ok(self
            .data
            .jobs
            .values()
            .filter(|job| name.matches(job.owner().name()) && job.ended_at().is_some())
            .max_by_key(|job| (job.ended_at(), job.id()))
            .cloned())
    }

    fn job_events_since(
        &self,
        since: Timestamp,
        filter: &LogFilter,
        limit: RecordLimit,
    ) -> Result<Vec<Event>, StoreError> {
        let mut events: Vec<(usize, &Event)> = self
            .data
            .events
            .iter()
            .enumerate()
            .filter(|(_, event)| event.at() >= since && filter.admits_job_event(event))
            .collect();
        events.sort_by_key(|(seq, event)| Reverse((event.at(), *seq)));
        Ok(events
            .into_iter()
            .take(limit.get())
            .map(|(_, event)| event.clone())
            .collect())
    }

    fn last_burst_grant(&self) -> Result<Option<Timestamp>, StoreError> {
        Ok(self
            .data
            .events
            .iter()
            .filter_map(|event| match event {
                Event::LeaseGranted {
                    at,
                    slot: Slot::Burst,
                    ..
                } => Some(*at),
                _ => None,
            })
            .max())
    }

    fn burst_grants(&self, jobs: &BTreeSet<JobId>) -> Result<BTreeSet<JobId>, StoreError> {
        Ok(self
            .data
            .events
            .iter()
            .filter_map(|event| match event {
                Event::LeaseGranted {
                    job,
                    slot: Slot::Burst,
                    ..
                } if jobs.contains(job) => Some(*job),
                _ => None,
            })
            .collect())
    }

    fn watch_events_since(
        &self,
        since: Timestamp,
        filter: &LogFilter,
        limit: RecordLimit,
    ) -> Result<Vec<(Seq, WatchEvent)>, StoreError> {
        let mut events: Vec<(usize, &WatchEvent)> = self
            .data
            .watch_events
            .iter()
            .enumerate()
            .filter(|(_, event)| event.at() >= since && filter.admits_watch_event(event))
            .collect();
        events.sort_by_key(|(seq, event)| Reverse((event.at(), *seq)));
        Ok(events
            .into_iter()
            .take(limit.get())
            .map(|(index, event)| (seq_of(index), event.clone()))
            .collect())
    }

    fn watch_event(&self, seq: Seq) -> Result<Option<(Seq, WatchEvent)>, StoreError> {
        Ok(index_of(seq)
            .and_then(|index| self.data.watch_events.get(index))
            .map(|event| (seq, event.clone())))
    }

    fn watch_events_after(
        &self,
        seq: Seq,
        limit: usize,
    ) -> Result<Vec<(Seq, WatchEvent)>, StoreError> {
        Ok(self
            .data
            .watch_events
            .iter()
            .enumerate()
            .map(|(index, event)| (seq_of(index), event))
            .filter(|(at, _)| *at > seq)
            .take(limit)
            .map(|(at, event)| (at, event.clone()))
            .collect())
    }

    fn newest_watch_seq(&self) -> Result<Seq, StoreError> {
        Ok(Seq::new(
            i64::try_from(self.data.watch_events.len()).unwrap_or(i64::MAX),
        ))
    }

    fn addressees_of(
        &self,
        seqs: &[Seq],
    ) -> Result<BTreeMap<Seq, BTreeSet<OwnerName>>, StoreError> {
        let mut found: BTreeMap<Seq, BTreeSet<OwnerName>> = BTreeMap::new();
        for letter in &self.data.letters {
            if seqs.contains(&letter.about.0) {
                found
                    .entry(letter.about.0)
                    .or_default()
                    .insert(letter.to.clone());
            }
        }
        Ok(found)
    }

    fn owners_who_used(&self, keys: &[WorkspaceKey]) -> Result<Vec<Used>, StoreError> {
        let mut newest: BTreeMap<OwnerName, Timestamp> = BTreeMap::new();
        for job in self.data.jobs.values() {
            if keys.contains(job.workspace()) {
                let last = newest
                    .entry(job.owner().name().clone())
                    .or_insert_with(|| job.last_activity());
                *last = (*last).max(job.last_activity());
            }
        }
        Ok(newest
            .into_iter()
            .map(|(owner, last)| Used { owner, last })
            .collect())
    }

    fn put_letters(
        &mut self,
        seq: Seq,
        owners: &BTreeSet<OwnerName>,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        let event = index_of(seq)
            .and_then(|index| self.data.watch_events.get(index))
            .cloned()
            .ok_or_else(|| StoreError::Query("a note about no event".into()))?;
        for owner in owners {
            let id = LetterId::new(i64::try_from(self.data.letters.len() + 1).unwrap_or(i64::MAX));
            self.data.letters.push(Letter {
                id,
                to: owner.clone(),
                about: (seq, event.clone()),
                at,
                read: Read::Unread,
            });
        }
        Ok(())
    }

    fn letters(&self, owner: &OwnerQuery, which: Which) -> Result<Vec<Letter>, StoreError> {
        let mut mine: Vec<Letter> = self
            .data
            .letters
            .iter()
            .filter(|letter| owner.matches(&letter.to))
            .cloned()
            .collect();
        match which {
            Which::Unread => mine.retain(|letter| letter.read == Read::Unread),
            Which::Newest(count) => {
                let surplus = mine.len().saturating_sub(count);
                mine.drain(..surplus);
            }
        }
        Ok(mine)
    }

    fn mark_read(&mut self, ids: &[LetterId], at: Timestamp) -> Result<(), StoreError> {
        for letter in &mut self.data.letters {
            if ids.contains(&letter.id) && letter.read == Read::Unread {
                letter.read = Read::ReadAt(at);
            }
        }
        Ok(())
    }

    fn unread(&self, owner: &OwnerQuery) -> Result<u64, StoreError> {
        Ok(self
            .data
            .letters
            .iter()
            .filter(|letter| owner.matches(&letter.to) && letter.read == Read::Unread)
            .count() as u64)
    }

    fn push_cursor(&self) -> Result<Option<Seq>, StoreError> {
        Ok(self.data.push_cursor)
    }

    fn delete_push_cursor(&mut self) -> Result<(), StoreError> {
        self.data.push_cursor = None;
        Ok(())
    }

    fn put_push_cursor(&mut self, seq: Seq) -> Result<(), StoreError> {
        self.data.push_cursor = Some(seq);
        Ok(())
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

    fn append_watch_event(&mut self, event: &WatchEvent) -> Result<Seq, StoreError> {
        self.data.watch_events.push(event.clone());
        Ok(seq_of(self.data.watch_events.len() - 1))
    }

    fn put_daemon_beat(&mut self, beat: &DaemonBeat) -> Result<(), StoreError> {
        self.data.beat = Some(beat.clone());
        Ok(())
    }

    fn daemon_beat(&self) -> Result<Option<DaemonBeat>, StoreError> {
        Ok(self.data.beat.clone())
    }

    fn put_daemon_run(&mut self, run: &DaemonRun) -> Result<(), StoreError> {
        self.data.run = Some(run.clone());
        Ok(())
    }

    fn daemon_run(&self) -> Result<Option<DaemonRun>, StoreError> {
        Ok(self.data.run.clone())
    }

    fn known_workspaces(&self) -> Result<Vec<WorkspaceKey>, StoreError> {
        let known: BTreeSet<WorkspaceKey> = self
            .data
            .jobs
            .values()
            .map(|job| job.workspace().clone())
            .collect();
        Ok(known.into_iter().collect())
    }

    fn workspace_uses(&self) -> Result<Vec<WorkspaceUse>, StoreError> {
        let mut newest: BTreeMap<WorkspaceKey, Timestamp> = BTreeMap::new();
        for job in self.data.jobs.values() {
            let last = newest
                .entry(job.workspace().clone())
                .or_insert_with(|| job.last_activity());
            *last = (*last).max(job.last_activity());
        }
        Ok(newest
            .into_iter()
            .map(|(workspace, last_used)| WorkspaceUse {
                workspace,
                last_used,
            })
            .collect())
    }

    fn lease_uses(&self) -> Result<Vec<WorkspaceUse>, StoreError> {
        let mut newest: BTreeMap<WorkspaceKey, Timestamp> = BTreeMap::new();
        for lease in self.data.leases.values() {
            let (job, last) = match lease {
                Lease::Active(active) => (active.job(), active.heartbeat_at()),
                Lease::Ended(ended) => (ended.job(), ended.ended_at()),
            };
            let Some(job) = self.data.jobs.get(&job) else {
                continue;
            };
            let entry = newest.entry(job.workspace().clone()).or_insert(last);
            *entry = (*entry).max(last);
        }
        Ok(newest
            .into_iter()
            .map(|(workspace, last_used)| WorkspaceUse {
                workspace,
                last_used,
            })
            .collect())
    }

    fn cleanings(&self) -> Result<Vec<Cleaning>, StoreError> {
        Ok(self.data.cleanings.values().cloned().collect())
    }

    fn put_cleaning(&mut self, cleaning: &Cleaning) -> Result<(), StoreError> {
        self.data
            .cleanings
            .insert(cleaning.target().clone(), cleaning.clone());
        Ok(())
    }

    fn delete_cleaning(&mut self, target: &WorkspaceKey) -> Result<(), StoreError> {
        self.data.cleanings.remove(target);
        Ok(())
    }

    fn live_sightings(&self) -> Result<Vec<Sighting>, StoreError> {
        let mut live: Vec<Sighting> = self
            .data
            .sightings
            .iter()
            .filter(|sighting| sighting.is_live())
            .cloned()
            .collect();
        live.sort_by_key(|sighting| (sighting.began_at(), sighting.process()));
        Ok(live)
    }

    fn latest_sighting_of(
        &self,
        process: &ProcessIdentity,
    ) -> Result<Option<Sighting>, StoreError> {
        Ok(self
            .data
            .sightings
            .iter()
            .filter(|sighting| sighting.process() == *process)
            .max_by_key(|sighting| sighting.began_at())
            .cloned())
    }

    fn recent_sightings(&self, limit: usize) -> Result<Vec<Sighting>, StoreError> {
        let ended_at = |sighting: &Sighting| sighting.finish().map(|finish| finish.at);
        let mut flagged: Vec<Sighting> = self
            .data
            .sightings
            .iter()
            .filter(|s| s.standing().is_finding())
            .cloned()
            .collect();
        flagged.sort_by_key(|s| (s.began_at(), s.process()));
        let mut ended: Vec<Sighting> = self
            .data
            .sightings
            .iter()
            .filter(|s| ended_at(s).is_some())
            .cloned()
            .collect();
        ended.sort_by_key(|s| std::cmp::Reverse((ended_at(s), s.began_at(), s.process())));
        flagged.extend(ended.into_iter().take(limit));
        Ok(flagged)
    }

    fn put_sighting(&mut self, sighting: &Sighting) -> Result<(), StoreError> {
        if sighting.is_live() {
            // A process has one sighting that is followed: one that began
            // again replaces the live one of the earlier run of readings.
            self.data.sightings.retain(|other| {
                !(other.is_live()
                    && other.process() == sighting.process()
                    && other.began_at() != sighting.began_at())
            });
        }
        let same = |other: &Sighting| {
            other.process() == sighting.process() && other.began_at() == sighting.began_at()
        };
        match self.data.sightings.iter_mut().find(|other| same(other)) {
            Some(stored) => *stored = sighting.clone(),
            None => self.data.sightings.push(sighting.clone()),
        }
        Ok(())
    }

    fn delete_sighting(&mut self, process: &ProcessIdentity) -> Result<(), StoreError> {
        self.data.sightings.retain(|sighting| {
            let suspected = sighting.standing() == Standing::Suspected;
            !(sighting.process() == *process && suspected)
        });
        Ok(())
    }

    fn forget_cleared_sightings_beyond(&mut self, keep: usize) -> Result<(), StoreError> {
        let mut cleared: Vec<(Timestamp, Sighting)> = self
            .data
            .sightings
            .iter()
            .filter_map(|sighting| {
                sighting
                    .finish()
                    .map(|finish| (finish.at, sighting.clone()))
            })
            .collect();
        cleared.sort_by_key(|(at, s)| std::cmp::Reverse((*at, s.began_at(), s.process())));
        let forgotten: Vec<Sighting> = cleared
            .into_iter()
            .skip(keep)
            .map(|(_, sighting)| sighting)
            .collect();
        self.data
            .sightings
            .retain(|sighting| !forgotten.contains(sighting));
        Ok(())
    }

    fn forget_loads_of_inactive_leases(&mut self) -> Result<(), StoreError> {
        let leases = &self.data.leases;
        self.data
            .loads
            .retain(|lease, _| matches!(leases.get(lease), Some(Lease::Active(_))));
        Ok(())
    }

    fn lease_load(&self, lease: LeaseId) -> Result<Option<LeaseLoad>, StoreError> {
        Ok(self.data.loads.get(&lease).copied())
    }

    fn put_lease_load(&mut self, load: &LeaseLoad) -> Result<(), StoreError> {
        self.data.loads.insert(load.lease, *load);
        Ok(())
    }

    fn lease_loads(&self) -> Result<Vec<LeaseLoad>, StoreError> {
        Ok(self.data.loads.values().copied().collect())
    }

    fn gauge_states(&self) -> Result<Vec<GaugeRecord>, StoreError> {
        Ok(self.data.gauges.values().cloned().collect())
    }

    fn put_gauge_state(&mut self, record: &GaugeRecord) -> Result<(), StoreError> {
        self.data.gauges.insert(record.id(), record.clone());
        Ok(())
    }

    fn delete_gauge_state(&mut self, gauge: &GaugeId) -> Result<(), StoreError> {
        self.data.gauges.remove(gauge);
        Ok(())
    }

    fn reaction_run(&self, key: &ReactionKey) -> Result<Option<ReactionRecord>, StoreError> {
        Ok(self.data.reaction_runs.get(key).copied())
    }

    fn reaction_runs(&self) -> Result<Vec<(ReactionKey, ReactionRecord)>, StoreError> {
        Ok(self
            .data
            .reaction_runs
            .iter()
            .map(|(key, record)| (key.clone(), *record))
            .collect())
    }

    fn put_reaction_run(
        &mut self,
        key: &ReactionKey,
        record: &ReactionRecord,
    ) -> Result<(), StoreError> {
        self.data.reaction_runs.insert(key.clone(), *record);
        Ok(())
    }

    fn schedules(&self) -> Result<Vec<(ScheduleName, Timestamp)>, StoreError> {
        Ok(self
            .data
            .schedules
            .iter()
            .map(|(name, at)| (name.clone(), *at))
            .collect())
    }

    fn put_schedule(
        &mut self,
        name: &ScheduleName,
        first_seen_at: Timestamp,
    ) -> Result<(), StoreError> {
        self.data
            .schedules
            .entry(name.clone())
            .or_insert(first_seen_at);
        Ok(())
    }

    fn keeps(&self) -> Result<Vec<DeclaredKeep>, StoreError> {
        Ok(self.data.keeps_in_order())
    }

    fn put_keep(&mut self, keep: &DeclaredKeep) -> Result<(), StoreError> {
        self.data.put_keep(keep);
        Ok(())
    }

    fn delete_keep(&mut self, id: KeepId) -> Result<(), StoreError> {
        self.data.keeps.remove(&id);
        Ok(())
    }

    fn last_free_point(&self, disk: &DiskSlot) -> Result<Option<FreePoint>, StoreError> {
        Ok(self
            .data
            .free
            .iter()
            .rev()
            .find(|point| point.disk == *disk)
            .cloned())
    }

    fn append_free_point(&mut self, point: &FreePoint) -> Result<(), StoreError> {
        // As the real store keeps them: only the window back from the newest.
        self.data.free.push(point.clone());
        let start = FreePoint::window_start(point.at);
        self.data.free.retain(|kept| kept.at >= start);
        Ok(())
    }

    fn free_points_since(&self, since: Timestamp) -> Result<Vec<FreePoint>, StoreError> {
        Ok(self
            .data
            .free
            .iter()
            .filter(|point| point.at >= since)
            .cloned()
            .collect())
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

    /// How many reads were asked for.
    pub fn reads(&self) -> usize {
        self.state().reads
    }

    /// Every sighting, live and ended, in the order each was first stored.
    pub fn sightings(&self) -> Vec<Sighting> {
        self.state().data.sightings.clone()
    }

    /// What was counted below this lease, if anything.
    pub fn lease_load(&self, lease: LeaseId) -> Option<LeaseLoad> {
        self.state().data.loads.get(&lease).copied()
    }

    /// The place the push loop has got to, if it ever ran.
    pub fn push_cursor(&self) -> Option<Seq> {
        self.state().data.push_cursor
    }

    /// Every note of every inbox, oldest first.
    pub fn letters(&self) -> Vec<Letter> {
        self.state().data.letters.clone()
    }

    /// What is kept of each watched resource, in the order of the names.
    pub fn gauge_states(&self) -> Vec<GaugeRecord> {
        self.state().data.gauges.values().cloned().collect()
    }

    /// What is kept of each reaction that ran under terms, in the order of
    /// their names.
    pub fn reaction_runs(&self) -> Vec<(ReactionKey, ReactionRecord)> {
        self.state()
            .data
            .reaction_runs
            .iter()
            .map(|(key, record)| (key.clone(), *record))
            .collect()
    }

    /// Plants the record of a reaction, as the daemon of an earlier run would
    /// have left it.
    pub fn plant_reaction_run(&self, key: ReactionKey, record: ReactionRecord) {
        self.state().data.reaction_runs.insert(key, record);
    }

    /// When each schedule was first seen by a daemon, in the order of their
    /// names.
    pub fn schedules(&self) -> Vec<(ScheduleName, Timestamp)> {
        self.state()
            .data
            .schedules
            .iter()
            .map(|(name, at)| (name.clone(), *at))
            .collect()
    }

    /// Plants the time a schedule was first seen at, as the daemon of an
    /// earlier run would have left it.
    pub fn plant_schedule(&self, name: ScheduleName, first_seen_at: Timestamp) {
        self.state().data.schedules.insert(name, first_seen_at);
    }

    /// Plants a record of a watched resource, as the daemon of an earlier run
    /// would have left it.
    pub fn plant_gauge_state(&self, record: GaugeRecord) {
        self.state().data.gauges.insert(record.id(), record);
    }

    /// Plants a sighting, as the daemon of an earlier run would have left it.
    pub fn plant_sighting(&self, sighting: Sighting) {
        self.state().data.sightings.push(sighting);
    }

    /// Removes every sighting, ended ones too.
    pub fn plant_clear_sightings(&self) {
        self.state().data.sightings.clear();
    }

    /// The holds for a cleaning that are stored, in order of their target.
    pub fn cleanings(&self) -> Vec<Cleaning> {
        self.state().data.cleanings.values().cloned().collect()
    }

    /// The keeps that were declared, in order of their path and owner.
    pub fn keeps(&self) -> Vec<DeclaredKeep> {
        self.state().data.keeps_in_order()
    }

    /// The points of the free space kept, oldest first.
    pub fn free_points(&self) -> Vec<FreePoint> {
        self.state().data.free.clone()
    }

    /// Plants a point of the free space, as an earlier round would have kept it.
    pub fn plant_free_point(&self, point: FreePoint) {
        self.state().data.free.push(point);
    }

    /// Plants a keep, as another lanectl process would have declared it.
    pub fn plant_keep(&self, keep: &DeclaredKeep) {
        self.state().data.put_keep(keep);
    }

    /// Takes a keep back, as another lanectl process would have.
    pub fn forget_keep(&self, id: KeepId) {
        self.state().data.keeps.remove(&id);
    }

    /// Plants a hold for a cleaning, as another lanectl process would have
    /// left it.
    pub fn plant_cleaning(&self, cleaning: Cleaning) {
        self.state()
            .data
            .cleanings
            .insert(cleaning.target().clone(), cleaning);
    }

    /// Plants a job, as another lanectl process would have queued it.
    pub fn plant_job(&self, job: Job) {
        self.state().data.jobs.insert(job.id(), job);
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

    /// Plants the daemon's beat, as a daemon that has started would have it.
    pub fn plant_daemon_beat(&self, beat: DaemonBeat) {
        self.state().data.beat = Some(beat);
    }

    /// The daemon's beat, or `None` when no daemon wrote one.
    pub fn daemon_beat(&self) -> Option<DaemonBeat> {
        self.state().data.beat.clone()
    }

    /// What the daemon recorded when it started, or `None` when no daemon did.
    pub fn daemon_run(&self) -> Option<DaemonRun> {
        self.state().data.run.clone()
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
