//! The state in the daemon's memory, and the transaction over it.
//!
//! ```text
//!   Data   jobs, leases (live and ended)   events, watch, free (the history kept)   Small (the rest)
//!   Tx::writing(data)   Undo { Small as it was, the lengths of the streams, the jobs and
//!                       leases as they were before their first change in this write }
//!   Undo::apply(data)   the memory as it was before the write
//! ```
//!
//! # Invariants
//!
//! - The answers are those of the old database: the same order, the same ties
//!   (see each method of [`StoreTx`]).
//! - The watch events are in the order of their seq, which only grows.
//! - A note whose watch event is no longer kept is not read: it is about
//!   nothing the inbox can show.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use crate::app::ports::{StoreError, StoreTx, Which};
use crate::domain::cleanup::{DeclaredKeep, WorkspaceUse};
use crate::domain::event::Event;
use crate::domain::guard::{LeaseLoad, Sighting, Standing};
use crate::domain::health::{
    DiskSlot, FreePoint, GaugeId, GaugeRecord, ReactionKey, ReactionRecord, ScheduleName,
};
use crate::domain::history::{JobFilter, LogFilter, RecordLimit};
use crate::domain::ids::{JobId, KeepId, LeaseId, OwnerName, OwnerQuery, WorkspaceKey};
use crate::domain::inbox::{Letter, LetterId, Read, Used};
use crate::domain::job::{Job, JobState};
use crate::domain::lane::Slot;
use crate::domain::lease::Lease;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::Cleaning;
use crate::domain::time::Timestamp;
use crate::domain::watch::{DaemonBeat, DaemonRun, Seq, WatchEvent};

/// One note of the inbox, as it is kept: the watch event it is about by its
/// seq.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Note {
    pub(super) id: LetterId,
    pub(super) to: OwnerName,
    pub(super) seq: Seq,
    pub(super) at: Timestamp,
    pub(super) read: Read,
}

/// When a workspace was last used: by a job (queued, seen, started or ended)
/// and by a lease (granted, beat or ended).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Uses {
    pub(super) job: Option<Timestamp>,
    pub(super) lease: Option<Timestamp>,
}

/// The later of a time that may be missing and one that is there.
fn later(was: Option<Timestamp>, at: Timestamp) -> Option<Timestamp> {
    Some(was.map_or(at, |was| was.max(at)))
}

/// Everything but the jobs, the leases and the streams of the history: small
/// enough to be copied whole for the undo of a write. A field an older version
/// wrote and this one no longer has (the census) is passed over when it is
/// read, as serde passes over a field it does not know.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct Small {
    #[serde(skip)]
    pub(super) beat: Option<DaemonBeat>,
    #[serde(skip)]
    pub(super) run: Option<DaemonRun>,
    pub(super) sightings: Vec<Sighting>,
    #[serde(with = "pairs")]
    pub(super) loads: BTreeMap<LeaseId, LeaseLoad>,
    #[serde(with = "pairs")]
    pub(super) gauges: BTreeMap<GaugeId, GaugeRecord>,
    #[serde(with = "pairs")]
    pub(super) reaction_runs: BTreeMap<ReactionKey, ReactionRecord>,
    #[serde(with = "pairs")]
    pub(super) schedules: BTreeMap<ScheduleName, Timestamp>,
    #[serde(skip)]
    pub(super) cleanings: BTreeMap<WorkspaceKey, Cleaning>,
    #[serde(with = "pairs")]
    pub(super) keeps: BTreeMap<KeepId, DeclaredKeep>,
    pub(super) notes: Vec<Note>,
    pub(super) next_note: i64,
    pub(super) push_cursor: Option<Seq>,
    #[serde(with = "pairs")]
    pub(super) uses: BTreeMap<WorkspaceKey, Uses>,
}

/// A map written as a list of `[key, value]` pairs, so keys need not be
/// strings.
mod pairs {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn serialize<K: Serialize, V: Serialize, S: Serializer>(
        map: &BTreeMap<K, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(map.iter())
    }

    pub(super) fn deserialize<'de, K, V, D>(deserializer: D) -> Result<BTreeMap<K, V>, D::Error>
    where
        K: Deserialize<'de> + Ord,
        V: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Ok(Vec::<(K, V)>::deserialize(deserializer)?
            .into_iter()
            .collect())
    }
}

/// The whole state in memory.
#[derive(Debug, Default)]
pub(super) struct Data {
    pub(super) jobs: BTreeMap<JobId, Job>,
    pub(super) leases: BTreeMap<LeaseId, Lease>,
    pub(super) events: Vec<Event>,
    pub(super) watch: Vec<(Seq, WatchEvent)>,
    /// The points of the free space of the watched disks, in the order they
    /// were kept.
    pub(super) free: Vec<FreePoint>,
    pub(super) last_seq: i64,
    pub(super) small: Small,
}

/// The id of a lease, active or ended.
pub(super) fn lease_id(lease: &Lease) -> LeaseId {
    match lease {
        Lease::Active(active) => active.id(),
        Lease::Ended(ended) => ended.id(),
    }
}

/// Whether a job is waiting or running.
fn is_live(job: &Job) -> bool {
    matches!(
        job.state(),
        JobState::Queued { .. } | JobState::Running { .. }
    )
}

impl Data {
    /// The watch event at `seq`, if it is kept.
    fn watch_at(&self, seq: Seq) -> Option<&WatchEvent> {
        self.watch
            .binary_search_by_key(&seq, |(at, _)| *at)
            .ok()
            .and_then(|index| self.watch.get(index))
            .map(|(_, event)| event)
    }

    /// The notes of `owner`, each with the watch event it is about, in the
    /// order they were written; a note about an event no longer kept is left
    /// out.
    fn notes_of(&self, owner: &OwnerQuery) -> Vec<Letter> {
        self.small
            .notes
            .iter()
            .filter(|note| owner.matches(&note.to))
            .filter_map(|note| {
                self.watch_at(note.seq).map(|event| Letter {
                    id: note.id,
                    to: note.to.clone(),
                    about: (note.seq, event.clone()),
                    at: note.at,
                    read: note.read,
                })
            })
            .collect()
    }

    /// Records the use of the workspace of `job`.
    fn use_job(&mut self, job: &Job) {
        let uses = self.small.uses.entry(job.workspace().clone()).or_default();
        uses.job = later(uses.job, job.last_activity());
    }

    /// Records the use of the workspace of the job of `lease`, when that job is
    /// kept.
    fn use_lease(&mut self, lease: &Lease) {
        let (job, last) = match lease {
            Lease::Active(active) => (active.job(), active.heartbeat_at()),
            Lease::Ended(ended) => (ended.job(), ended.ended_at()),
        };
        let Some(workspace) = self.jobs.get(&job).map(|job| job.workspace().clone()) else {
            return;
        };
        let uses = self.small.uses.entry(workspace).or_default();
        uses.lease = later(uses.lease, last);
    }

    /// Drops the oldest records of each stream of the history beyond `limit`,
    /// once there are a quarter more than it: the events, the watch events
    /// (and the notes about them), the points of the free space, and the jobs
    /// and the leases that ended. The points of the free space older than the
    /// window back from the newest one ([`FreePoint::window_start`]) are
    /// dropped too.
    pub(super) fn trim(&mut self, limit: usize) {
        let over = |len: usize| len > limit.saturating_add(limit / 4);
        if let Some(newest) = self.free.last().map(|point| point.at) {
            let start = FreePoint::window_start(newest);
            if self.free.first().is_some_and(|point| point.at < start) {
                self.free.retain(|point| point.at >= start);
            }
        }
        if over(self.free.len()) {
            let surplus = self.free.len().saturating_sub(limit);
            self.free.drain(..surplus);
        }
        if over(self.events.len()) {
            let surplus = self.events.len().saturating_sub(limit);
            self.events.drain(..surplus);
        }
        if over(self.watch.len()) {
            let surplus = self.watch.len().saturating_sub(limit);
            self.watch.drain(..surplus);
            if let Some((first, _)) = self.watch.first() {
                let first = *first;
                self.small.notes.retain(|note| note.seq >= first);
            }
        }
        let mut ended: Vec<(Timestamp, JobId)> = self
            .jobs
            .values()
            .filter_map(|job| job.ended_at().map(|at| (at, job.id())))
            .collect();
        if over(ended.len()) {
            ended.sort_unstable();
            let surplus = ended.len().saturating_sub(limit);
            for (_, id) in ended.into_iter().take(surplus) {
                self.jobs.remove(&id);
            }
        }
        let mut ended: Vec<(Timestamp, LeaseId)> = self
            .leases
            .values()
            .filter_map(|lease| match lease {
                Lease::Ended(ended) => Some((ended.ended_at(), ended.id())),
                Lease::Active(_) => None,
            })
            .collect();
        if over(ended.len()) {
            ended.sort_unstable();
            let surplus = ended.len().saturating_sub(limit);
            for (_, id) in ended.into_iter().take(surplus) {
                self.leases.remove(&id);
            }
        }
    }
}

/// What a write changed, so that it can be written to the files or undone.
#[derive(Debug, Default)]
pub(super) struct Undo {
    small: Option<Small>,
    events_len: usize,
    watch_len: usize,
    free_len: usize,
    last_seq: i64,
    jobs: BTreeMap<JobId, Option<Job>>,
    leases: BTreeMap<LeaseId, Option<Lease>>,
}

impl Undo {
    /// Puts `data` back as it was before the write.
    pub(super) fn apply(self, data: &mut Data) {
        if let Some(small) = self.small {
            data.small = small;
        }
        data.events.truncate(self.events_len);
        data.watch.truncate(self.watch_len);
        data.free.truncate(self.free_len);
        data.last_seq = self.last_seq;
        for (id, was) in self.jobs {
            match was {
                Some(job) => data.jobs.insert(id, job),
                None => data.jobs.remove(&id),
            };
        }
        for (id, was) in self.leases {
            match was {
                Some(lease) => data.leases.insert(id, lease),
                None => data.leases.remove(&id),
            };
        }
    }

    /// The events the write appended.
    pub(super) fn new_events<'d>(&self, data: &'d Data) -> &'d [Event] {
        data.events.get(self.events_len..).unwrap_or_default()
    }

    /// The watch events the write appended.
    pub(super) fn new_watch<'d>(&self, data: &'d Data) -> &'d [(Seq, WatchEvent)] {
        data.watch.get(self.watch_len..).unwrap_or_default()
    }

    /// The points of the free space the write appended.
    pub(super) fn new_free<'d>(&self, data: &'d Data) -> &'d [FreePoint] {
        data.free.get(self.free_len..).unwrap_or_default()
    }

    /// The jobs the write put.
    pub(super) fn changed_jobs(&self) -> impl Iterator<Item = &JobId> {
        self.jobs.keys()
    }

    /// The job `id` as it was before the write, if it was there.
    pub(super) fn was_job(&self, id: &JobId) -> Option<&Job> {
        self.jobs.get(id).and_then(Option::as_ref)
    }

    /// The lease `id` as it was before the write, if it was there.
    pub(super) fn was_lease(&self, id: &LeaseId) -> Option<&Lease> {
        self.leases.get(id).and_then(Option::as_ref)
    }

    /// The leases the write put.
    pub(super) fn changed_leases(&self) -> impl Iterator<Item = &LeaseId> {
        self.leases.keys()
    }
}

/// A transaction over the memory.
pub(super) struct Tx<'d> {
    data: &'d mut Data,
    undo: Undo,
}

impl<'d> Tx<'d> {
    /// A transaction that only reads.
    pub(super) fn reading(data: &'d mut Data) -> Self {
        Self {
            data,
            undo: Undo::default(),
        }
    }

    /// A transaction that may write, ready to be undone.
    pub(super) fn writing(data: &'d mut Data) -> Self {
        let undo = Undo {
            small: Some(data.small.clone()),
            events_len: data.events.len(),
            watch_len: data.watch.len(),
            free_len: data.free.len(),
            last_seq: data.last_seq,
            ..Undo::default()
        };
        Self { data, undo }
    }

    /// What the write changed.
    pub(super) fn finish(self) -> Undo {
        self.undo
    }
}

impl StoreTx for Tx<'_> {
    fn live_jobs(&self) -> Result<Vec<Job>, StoreError> {
        Ok(self
            .data
            .jobs
            .values()
            .filter(|job| is_live(job))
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
        events.sort_by_key(|(place, event)| Reverse((event.at(), *place)));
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
        let mut events: Vec<&(Seq, WatchEvent)> = self
            .data
            .watch
            .iter()
            .filter(|(_, event)| event.at() >= since && filter.admits_watch_event(event))
            .collect();
        events.sort_by_key(|(seq, event)| Reverse((event.at(), *seq)));
        Ok(events.into_iter().take(limit.get()).cloned().collect())
    }

    fn watch_event(&self, seq: Seq) -> Result<Option<(Seq, WatchEvent)>, StoreError> {
        Ok(self.data.watch_at(seq).map(|event| (seq, event.clone())))
    }

    fn watch_events_after(
        &self,
        seq: Seq,
        limit: usize,
    ) -> Result<Vec<(Seq, WatchEvent)>, StoreError> {
        let from = self.data.watch.partition_point(|(at, _)| *at <= seq);
        Ok(self
            .data
            .watch
            .iter()
            .skip(from)
            .take(limit)
            .cloned()
            .collect())
    }

    fn newest_watch_seq(&self) -> Result<Seq, StoreError> {
        Ok(Seq::new(self.data.last_seq))
    }

    fn addressees_of(
        &self,
        seqs: &[Seq],
    ) -> Result<BTreeMap<Seq, BTreeSet<OwnerName>>, StoreError> {
        let mut found: BTreeMap<Seq, BTreeSet<OwnerName>> = BTreeMap::new();
        for note in &self.data.small.notes {
            if seqs.contains(&note.seq) {
                found.entry(note.seq).or_default().insert(note.to.clone());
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
        if self.data.watch_at(seq).is_none() {
            return Err(StoreError::Query("a note about no event".into()));
        }
        if self
            .data
            .small
            .notes
            .iter()
            .any(|note| note.seq == seq && owners.contains(&note.to))
        {
            return Err(StoreError::Query(
                "a second note to one owner about one event".into(),
            ));
        }
        for owner in owners {
            self.data.small.next_note = self.data.small.next_note.saturating_add(1);
            self.data.small.notes.push(Note {
                id: LetterId::new(self.data.small.next_note),
                to: owner.clone(),
                seq,
                at,
                read: Read::Unread,
            });
        }
        Ok(())
    }

    fn letters(&self, owner: &OwnerQuery, which: Which) -> Result<Vec<Letter>, StoreError> {
        let mut mine = self.data.notes_of(owner);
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
        for note in &mut self.data.small.notes {
            if ids.contains(&note.id) && note.read == Read::Unread {
                note.read = Read::ReadAt(at);
            }
        }
        Ok(())
    }

    fn unread(&self, owner: &OwnerQuery) -> Result<u64, StoreError> {
        let unread = self
            .data
            .notes_of(owner)
            .iter()
            .filter(|letter| letter.read == Read::Unread)
            .count();
        Ok(u64::try_from(unread).unwrap_or(u64::MAX))
    }

    fn push_cursor(&self) -> Result<Option<Seq>, StoreError> {
        Ok(self.data.small.push_cursor)
    }

    fn delete_push_cursor(&mut self) -> Result<(), StoreError> {
        self.data.small.push_cursor = None;
        Ok(())
    }

    fn put_push_cursor(&mut self, seq: Seq) -> Result<(), StoreError> {
        self.data.small.push_cursor = Some(seq);
        Ok(())
    }

    fn put_job(&mut self, job: &Job) -> Result<(), StoreError> {
        let id = job.id();
        if !self.undo.jobs.contains_key(&id) {
            let was = self.data.jobs.get(&id).cloned();
            self.undo.jobs.insert(id, was);
        }
        self.data.use_job(job);
        self.data.jobs.insert(id, job.clone());
        Ok(())
    }

    fn put_lease(&mut self, lease: &Lease) -> Result<(), StoreError> {
        let id = lease_id(lease);
        if !self.undo.leases.contains_key(&id) {
            let was = self.data.leases.get(&id).cloned();
            self.undo.leases.insert(id, was);
        }
        self.data.use_lease(lease);
        self.data.leases.insert(id, lease.clone());
        Ok(())
    }

    fn append_event(&mut self, event: &Event) -> Result<(), StoreError> {
        self.data.events.push(event.clone());
        Ok(())
    }

    fn append_watch_event(&mut self, event: &WatchEvent) -> Result<Seq, StoreError> {
        self.data.last_seq = self.data.last_seq.saturating_add(1);
        let seq = Seq::new(self.data.last_seq);
        self.data.watch.push((seq, event.clone()));
        Ok(seq)
    }

    fn put_daemon_beat(&mut self, beat: &DaemonBeat) -> Result<(), StoreError> {
        self.data.small.beat = Some(beat.clone());
        Ok(())
    }

    fn daemon_beat(&self) -> Result<Option<DaemonBeat>, StoreError> {
        Ok(self.data.small.beat.clone())
    }

    fn put_daemon_run(&mut self, run: &DaemonRun) -> Result<(), StoreError> {
        self.data.small.run = Some(run.clone());
        Ok(())
    }

    fn daemon_run(&self) -> Result<Option<DaemonRun>, StoreError> {
        Ok(self.data.small.run.clone())
    }

    fn known_workspaces(&self) -> Result<Vec<WorkspaceKey>, StoreError> {
        Ok(self
            .data
            .small
            .uses
            .iter()
            .filter(|(_, uses)| uses.job.is_some())
            .map(|(workspace, _)| workspace.clone())
            .collect())
    }

    fn workspace_uses(&self) -> Result<Vec<WorkspaceUse>, StoreError> {
        Ok(self
            .data
            .small
            .uses
            .iter()
            .filter_map(|(workspace, uses)| {
                uses.job.map(|last_used| WorkspaceUse {
                    workspace: workspace.clone(),
                    last_used,
                })
            })
            .collect())
    }

    fn lease_uses(&self) -> Result<Vec<WorkspaceUse>, StoreError> {
        Ok(self
            .data
            .small
            .uses
            .iter()
            .filter_map(|(workspace, uses)| {
                uses.lease.map(|last_used| WorkspaceUse {
                    workspace: workspace.clone(),
                    last_used,
                })
            })
            .collect())
    }

    fn cleanings(&self) -> Result<Vec<Cleaning>, StoreError> {
        Ok(self.data.small.cleanings.values().cloned().collect())
    }

    fn put_cleaning(&mut self, cleaning: &Cleaning) -> Result<(), StoreError> {
        self.data
            .small
            .cleanings
            .insert(cleaning.target().clone(), cleaning.clone());
        Ok(())
    }

    fn delete_cleaning(&mut self, target: &WorkspaceKey) -> Result<(), StoreError> {
        self.data.small.cleanings.remove(target);
        Ok(())
    }

    fn live_sightings(&self) -> Result<Vec<Sighting>, StoreError> {
        let mut live: Vec<Sighting> = self
            .data
            .small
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
            .small
            .sightings
            .iter()
            .filter(|sighting| sighting.process() == *process)
            .max_by_key(|sighting| sighting.began_at())
            .cloned())
    }

    fn recent_sightings(&self, limit: usize) -> Result<Vec<Sighting>, StoreError> {
        let ended_at = |sighting: &Sighting| sighting.finish().map(|finish| finish.at);
        let sightings = &self.data.small.sightings;
        let mut flagged: Vec<Sighting> = sightings
            .iter()
            .filter(|sighting| sighting.standing().is_finding())
            .cloned()
            .collect();
        flagged.sort_by_key(|sighting| (sighting.began_at(), sighting.process()));
        let mut ended: Vec<Sighting> = sightings
            .iter()
            .filter(|sighting| ended_at(sighting).is_some())
            .cloned()
            .collect();
        ended.sort_by_key(|sighting| {
            Reverse((ended_at(sighting), sighting.began_at(), sighting.process()))
        });
        flagged.extend(ended.into_iter().take(limit));
        Ok(flagged)
    }

    fn put_sighting(&mut self, sighting: &Sighting) -> Result<(), StoreError> {
        let sightings = &mut self.data.small.sightings;
        if sighting.is_live() {
            // A process has one sighting that is followed: one that began
            // again replaces the live one of the earlier run of readings.
            sightings.retain(|other| {
                !(other.is_live()
                    && other.process() == sighting.process()
                    && other.began_at() != sighting.began_at())
            });
        }
        let same = |other: &Sighting| {
            other.process() == sighting.process() && other.began_at() == sighting.began_at()
        };
        match sightings.iter_mut().find(|other| same(other)) {
            Some(stored) => *stored = sighting.clone(),
            None => sightings.push(sighting.clone()),
        }
        Ok(())
    }

    fn delete_sighting(&mut self, process: &ProcessIdentity) -> Result<(), StoreError> {
        self.data.small.sightings.retain(|sighting| {
            let suspected = sighting.standing() == Standing::Suspected;
            !(sighting.process() == *process && suspected)
        });
        Ok(())
    }

    fn forget_cleared_sightings_beyond(&mut self, keep: usize) -> Result<(), StoreError> {
        let mut cleared: Vec<(Timestamp, Sighting)> = self
            .data
            .small
            .sightings
            .iter()
            .filter_map(|sighting| {
                sighting
                    .finish()
                    .map(|finish| (finish.at, sighting.clone()))
            })
            .collect();
        cleared
            .sort_by_key(|(at, sighting)| Reverse((*at, sighting.began_at(), sighting.process())));
        let forgotten: Vec<Sighting> = cleared
            .into_iter()
            .skip(keep)
            .map(|(_, sighting)| sighting)
            .collect();
        self.data
            .small
            .sightings
            .retain(|sighting| !forgotten.contains(sighting));
        Ok(())
    }

    fn forget_loads_of_inactive_leases(&mut self) -> Result<(), StoreError> {
        let leases = &self.data.leases;
        self.data
            .small
            .loads
            .retain(|lease, _| matches!(leases.get(lease), Some(Lease::Active(_))));
        Ok(())
    }

    fn lease_load(&self, lease: LeaseId) -> Result<Option<LeaseLoad>, StoreError> {
        Ok(self.data.small.loads.get(&lease).copied())
    }

    fn put_lease_load(&mut self, load: &LeaseLoad) -> Result<(), StoreError> {
        self.data.small.loads.insert(load.lease, *load);
        Ok(())
    }

    fn lease_loads(&self) -> Result<Vec<LeaseLoad>, StoreError> {
        Ok(self.data.small.loads.values().copied().collect())
    }

    fn gauge_states(&self) -> Result<Vec<GaugeRecord>, StoreError> {
        Ok(self.data.small.gauges.values().cloned().collect())
    }

    fn put_gauge_state(&mut self, record: &GaugeRecord) -> Result<(), StoreError> {
        self.data.small.gauges.insert(record.id(), record.clone());
        Ok(())
    }

    fn delete_gauge_state(&mut self, gauge: &GaugeId) -> Result<(), StoreError> {
        self.data.small.gauges.remove(gauge);
        Ok(())
    }

    fn reaction_run(&self, key: &ReactionKey) -> Result<Option<ReactionRecord>, StoreError> {
        Ok(self.data.small.reaction_runs.get(key).copied())
    }

    fn reaction_runs(&self) -> Result<Vec<(ReactionKey, ReactionRecord)>, StoreError> {
        Ok(self
            .data
            .small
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
        self.data.small.reaction_runs.insert(key.clone(), *record);
        Ok(())
    }

    fn schedules(&self) -> Result<Vec<(ScheduleName, Timestamp)>, StoreError> {
        Ok(self
            .data
            .small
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
            .small
            .schedules
            .entry(name.clone())
            .or_insert(first_seen_at);
        Ok(())
    }

    fn keeps(&self) -> Result<Vec<DeclaredKeep>, StoreError> {
        let mut keeps: Vec<DeclaredKeep> = self.data.small.keeps.values().cloned().collect();
        keeps.sort_by(|a, b| (&a.path, &a.owner).cmp(&(&b.path, &b.owner)));
        Ok(keeps)
    }

    fn put_keep(&mut self, keep: &DeclaredKeep) -> Result<(), StoreError> {
        let keeps = &mut self.data.small.keeps;
        keeps.retain(|_, kept| (&kept.path, &kept.owner) != (&keep.path, &keep.owner));
        keeps.insert(keep.id, keep.clone());
        Ok(())
    }

    fn delete_keep(&mut self, id: KeepId) -> Result<(), StoreError> {
        self.data.small.keeps.remove(&id);
        Ok(())
    }

    fn last_free_point(&self, disk: &DiskSlot) -> Result<Option<FreePoint>, StoreError> {
        Ok(self
            .data
            .free
            .iter()
            .rev()
            .find(|point| &point.disk == disk)
            .cloned())
    }

    fn append_free_point(&mut self, point: &FreePoint) -> Result<(), StoreError> {
        self.data.free.push(point.clone());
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
