//! The store port: the durable record of jobs, leases, events and the
//! daemon's own life, read and written one transaction at a time.
//!
//! The caller hands the store a closure and the store runs it inside one
//! transaction, so reading, deciding with the domain and writing happen
//! together:
//!
//! ```text
//!   Store::read(f)   begin (deferred) ── f(&dyn StoreTx) ── end        nothing is written
//!   Store::write(f)  begin (immediate) ─ f(&mut dyn StoreTx) ─┬─ Ok  ──> commit
//!                                                              └─ Err ──> roll back
//! ```
//!
//! The closure builds a [`Queue`](crate::domain::queue::Queue) from what
//! [`StoreTx`] reads, calls the queue's transitions and writes the values they
//! return. [`StoreTx`] has no search of its own: which lease an id points at, and
//! how a state is composed, are the domain's decisions.
//!
//! The daemon's life is kept beside the jobs: watch events (appended, never
//! changed), one beat, the record of the daemon that last started, and one
//! run, what that daemon started with (the program, and what its settings were
//! built from), written in the same write as the start. What the
//! guard follows is kept there too: the sightings of builds outside a lease,
//! live and ended, and how many builds were seen below each lease. What the
//! health check follows is kept there too: one record per watched resource, of
//! whether it is short, whether it can be read, when it was last read and what
//! it was judged for. What the reactions of an alert that run under terms keep
//! is kept there too: one record per reaction, of when it was last started and
//! what it waits for; a schedule keeps its record the same way, and one row
//! more, of when a daemon first saw it. What a cleaning holds is kept there too: one row per
//! workspace held for a cleaning, which every use case that loads the queue
//! reads back, so a hold stops a job whichever command places it. What
//! `lanectl keep` declared is kept there too: one row per (path, owner), which
//! a cleaning reads before it looks at a workspace; the keeps of the settings
//! are not stored. The workspaces lanectl knows, and when each was last used,
//! are read from the jobs (and, for the lapse of an idle keep, from the
//! leases held there too). What is written down for the owners who worked in a
//! place that was removed is kept there too: one note for each owner and event
//! (an inbox), written in the same write as the event, and one row that says
//! how far the push loop of the daemon has got in the record of the daemon.
//! The record is read back for `history`, `log` and
//! `wait`: the jobs that ended since a time, the events of jobs and of the
//! daemon since a time, and the last job of an owner. Which of them to ask for,
//! and what the answers add up to, is [`crate::domain::history`]'s; the store
//! only reads the newest ones that match, as many as asked.
//!
//! # Invariants
//!
//! - A write is atomic. When the closure returns `Err`, none of its writes is
//!   kept, so a job and its events never disagree after a failure.
//! - The closure runs at most once, on a thread the store chooses, while it
//!   holds the transaction. It must be short and must not wait for anything
//!   outside the store.
//! - Dropping the future of [`Store::read`] or [`Store::write`] is safe. A
//!   request that has not started is discarded and changes nothing. A write
//!   that has started runs to its commit, because stopping half way would
//!   leave a half-applied state; so a caller that gave up may still find its
//!   write committed.
//! - The methods are `async` and do not block the polling thread; the adapter
//!   does its blocking work on a thread of its own.
//! - A row that cannot be mapped to a domain value is
//!   [`StoreError::Corrupt`], not a panic and not a skipped row.
//!
//! # Errors
//!
//! One [`StoreError`] variant per kind of step that failed, each keeping the
//! cause. [`StoreError::Busy`] means another process held the store past its
//! timeout; it is the one failure a caller may expect and wait out.
//! "Not found" is never an error here: it is `None` from a [`StoreTx`] read or
//! a `NotFound` decision of the domain.

use std::future::Future;

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use super::SourceError;
use crate::app::RunRecord;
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

/// Which notes of an inbox to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    /// Every note that was not read.
    Unread,
    /// The newest `n` notes, read or not.
    Newest(usize),
}

/// Why a store operation failed.
#[derive(Debug, Error)]
pub enum StoreError {
    /// The store could not be opened.
    #[error("the store could not be opened")]
    Open(#[source] SourceError),
    /// The store's schema could not be brought up to date.
    #[error("the store could not be migrated")]
    Migrate(#[source] SourceError),
    /// A transaction could not begin.
    #[error("a transaction could not begin")]
    Begin(#[source] SourceError),
    /// A read or a write inside a transaction failed.
    #[error("a query failed")]
    Query(#[source] SourceError),
    /// A transaction could not commit.
    #[error("a transaction could not commit")]
    Commit(#[source] SourceError),
    /// Another process held the store past the timeout.
    #[error("the store was busy past its timeout")]
    Busy(#[source] SourceError),
    /// The request was discarded before it started, because its caller gave up.
    #[error("the request was cancelled before it started")]
    Cancelled,
    /// The store has been closed.
    #[error("the store is closed")]
    Closed,
    /// A stored row does not map to a domain value.
    #[error("a stored row is not a valid record")]
    Corrupt(#[source] SourceError),
}

/// What a closure can do inside one transaction.
///
/// Reading takes `&self` and writing takes `&mut self`, so a closure given a
/// `&dyn StoreTx` by [`Store::read`] cannot write.
pub trait StoreTx {
    /// The jobs that are waiting or running.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn live_jobs(&self) -> Result<Vec<Job>, StoreError>;

    /// The leases that are active.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn active_leases(&self) -> Result<Vec<Lease>, StoreError>;

    /// The job with this id in whatever state it is in, or `None`.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn job(&self, id: JobId) -> Result<Option<Job>, StoreError>;

    /// The lease with this id, active or ended, or `None`.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn lease(&self, id: LeaseId) -> Result<Option<Lease>, StoreError>;

    /// The jobs that ended at or after `since`, the one that ended last first,
    /// at most `limit` of them, among those `filter` admits. A job that has not
    /// ended is not among them (that is [`live_jobs`](Self::live_jobs)).
    /// Jobs that ended at one time come the one with the larger id first.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row is not a job.
    fn jobs_since(
        &self,
        since: Timestamp,
        filter: &JobFilter,
        limit: RecordLimit,
    ) -> Result<Vec<Job>, StoreError>;

    /// The last job asked for under `name`, the one queued last, in whatever
    /// state it is in, or `None` when nothing was ever asked for under it.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row is not a job.
    fn last_job_of_owner(&self, name: &OwnerQuery) -> Result<Option<Job>, StoreError>;

    /// The job asked for under `name` that ended last, by when it ended and not
    /// by when it was queued (a job queued first may end last), or `None` when
    /// no job of that name has ended. A job that has not ended is not among
    /// them, as in [`jobs_since`](Self::jobs_since); the one that ended at the
    /// same time with the larger id is the one.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row is not a job.
    fn last_ended_job_of_owner(&self, name: &OwnerQuery) -> Result<Option<Job>, StoreError>;

    /// The events of jobs that happened at or after `since`, the one appended
    /// last first, at most `limit` of them, among those `filter` admits.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row is not an event.
    fn job_events_since(
        &self,
        since: Timestamp,
        filter: &LogFilter,
        limit: RecordLimit,
    ) -> Result<Vec<Event>, StoreError>;

    /// When the last slot above a lane's capacity was granted: the latest
    /// time of the `LeaseGranted` events whose slot is
    /// [`Slot::Burst`](crate::domain::lane::Slot::Burst), or `None` when no
    /// such slot was ever granted.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn last_burst_grant(&self) -> Result<Option<Timestamp>, StoreError>;

    /// Which of `jobs` were granted their slot above a lane's capacity: the
    /// ones with a `LeaseGranted` event whose slot is
    /// [`Slot::Burst`](crate::domain::lane::Slot::Burst). A job of `jobs` with
    /// a grant within the capacity, or with no grant, is not among them.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn burst_grants(&self, jobs: &BTreeSet<JobId>) -> Result<BTreeSet<JobId>, StoreError>;

    /// The events of the daemon that happened at or after `since`, each with
    /// its [`Seq`], the one appended last first, at most `limit` of them,
    /// among those `filter` admits. None when `filter` is on one job: the
    /// daemon's events are about no job ([`LogFilter::includes_watch`]).
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row is not an event.
    fn watch_events_since(
        &self,
        since: Timestamp,
        filter: &LogFilter,
        limit: RecordLimit,
    ) -> Result<Vec<(Seq, WatchEvent)>, StoreError>;

    /// The event of the daemon at `seq`, or `None` when there is none: the
    /// time of the event and the limit of a read do not matter.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when
    /// the row is not an event.
    fn watch_event(&self, seq: Seq) -> Result<Option<(Seq, WatchEvent)>, StoreError>;

    /// The events of the daemon after `seq` (not `seq` itself), the one
    /// appended first first, at most `limit` of them.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row is not an event.
    fn watch_events_after(
        &self,
        seq: Seq,
        limit: usize,
    ) -> Result<Vec<(Seq, WatchEvent)>, StoreError>;

    /// The place of the event of the daemon that was appended last, or
    /// [`Seq::ZERO`] when there is none.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn newest_watch_seq(&self) -> Result<Seq, StoreError>;

    /// The owners whose inbox holds a note about each of the events at `seqs`.
    /// An event no note was written for is not in the answer.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// stored name is not an owner name.
    fn addressees_of(&self, seqs: &[Seq])
    -> Result<BTreeMap<Seq, BTreeSet<OwnerName>>, StoreError>;

    /// The owners that had a job in any of the workspaces `keys`, each with
    /// the newest time any such job recorded: the one definition of the last
    /// use of a workspace that [`workspace_uses`](Self::workspace_uses) has.
    /// Not limited by any period. In owner order.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// stored name is not an owner name.
    fn owners_who_used(&self, keys: &[WorkspaceKey]) -> Result<Vec<Used>, StoreError>;

    /// Writes a note, unread and made at `at`, for each of `owners` about the
    /// event at `seq`.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_letters(
        &mut self,
        seq: Seq,
        owners: &BTreeSet<OwnerName>,
        at: Timestamp,
    ) -> Result<(), StoreError>;

    /// The notes in the inbox of `owner`, the oldest first.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row is not a note.
    fn letters(&self, owner: &OwnerQuery, which: Which) -> Result<Vec<Letter>, StoreError>;

    /// Marks the notes `ids` read at `at`. A note that was read keeps the time
    /// it was read at.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn mark_read(&mut self, ids: &[LetterId], at: Timestamp) -> Result<(), StoreError>;

    /// How many unread notes the inbox of `owner` holds.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn unread(&self, owner: &OwnerQuery) -> Result<u64, StoreError>;

    /// The place of the last event the push loop has dealt with, or `None`
    /// when no push loop ever ran.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn push_cursor(&self) -> Result<Option<Seq>, StoreError>;

    /// Stores `seq` as the place of the last event the push loop has dealt
    /// with.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_push_cursor(&mut self, seq: Seq) -> Result<(), StoreError>;

    /// Removes the push cursor; nothing happens when there is none.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn delete_push_cursor(&mut self) -> Result<(), StoreError>;

    /// Stores `job`, replacing the job of the same id.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_job(&mut self, job: &Job) -> Result<(), StoreError>;

    /// Stores `lease`, replacing the lease of the same id.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_lease(&mut self, lease: &Lease) -> Result<(), StoreError>;

    /// Appends `event` to the record of what happened. Events are never
    /// changed or removed.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn append_event(&mut self, event: &Event) -> Result<(), StoreError>;

    /// Appends `event` to the record of what the daemon did, and gives its
    /// place in it. Like the events of jobs, watch events are never changed or
    /// removed.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn append_watch_event(&mut self, event: &WatchEvent) -> Result<Seq, StoreError>;

    /// Stores `beat` as the one record of the daemon, replacing the one that
    /// was there.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_daemon_beat(&mut self, beat: &DaemonBeat) -> Result<(), StoreError>;

    /// The daemon's beat, or `None` when no daemon ever wrote one.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn daemon_beat(&self) -> Result<Option<DaemonBeat>, StoreError>;

    /// Stores `run` as the one record of what the daemon started with,
    /// replacing the one that was there.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_daemon_run(&mut self, run: &RunRecord) -> Result<(), StoreError>;

    /// What the daemon that last started recorded of itself, or `None` when no
    /// daemon of this version ever did. It may be the record of an earlier
    /// daemon than the one the beat names:
    /// [`DaemonRun::belongs_to`](crate::domain::watch::DaemonRun::belongs_to)
    /// says.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn daemon_run(&self) -> Result<Option<RunRecord>, StoreError>;

    /// The distinct workspaces of every job ever recorded, in no set order.
    /// These are the workspaces lanectl knows, from which the guard picks the
    /// innermost one around a process.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn known_workspaces(&self) -> Result<Vec<WorkspaceKey>, StoreError>;

    /// Each workspace of any job ever recorded, with the newest time any job
    /// in it was queued, seen waiting, started or ended, in workspace order.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn workspace_uses(&self) -> Result<Vec<WorkspaceUse>, StoreError>;

    /// Each workspace a lease was ever held in (the workspace of the lease's
    /// job), with the newest time any lease there was granted, beat or ended,
    /// in workspace order. A lease whose job is not stored is not counted.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// stored workspace is not a workspace key.
    fn lease_uses(&self) -> Result<Vec<WorkspaceUse>, StoreError>;

    /// The holds for a cleaning that are stored, in order of their target.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row is not a hold a cleaning could have made.
    fn cleanings(&self) -> Result<Vec<Cleaning>, StoreError>;

    /// Stores `cleaning`, replacing the hold of the same target.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_cleaning(&mut self, cleaning: &Cleaning) -> Result<(), StoreError>;

    /// Removes the hold whose target is `target`; nothing happens when there
    /// is none.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn delete_cleaning(&mut self, target: &WorkspaceKey) -> Result<(), StoreError>;

    /// The sightings that are still followed: suspected ones, flagged ones and
    /// those being asked to stop.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn live_sightings(&self) -> Result<Vec<Sighting>, StoreError>;

    /// The sighting of `process` that began last, whether it is still followed
    /// or ended, or `None` when the store holds none (an ended sighting is
    /// kept only among the newest ones, so an old one may be gone).
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn latest_sighting_of(&self, process: &ProcessIdentity)
    -> Result<Option<Sighting>, StoreError>;

    /// What `status` shows of the guard: every finding that is not over (the
    /// flagged sightings and those being asked to stop), oldest first, then the
    /// `limit` sightings that ended last, newest first.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn recent_sightings(&self, limit: usize) -> Result<Vec<Sighting>, StoreError>;

    /// Stores `sighting`, replacing the record of the same process and
    /// `began_at`. A sighting of the same process that began at another time is
    /// another record and is left as it is, except that a sighting that is
    /// still followed replaces the one the process had that is still followed:
    /// a process has one at a time, and a finding that went back to suspected
    /// has begun again.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_sighting(&mut self, sighting: &Sighting) -> Result<(), StoreError>;

    /// Removes the suspected sighting of `process`, which the guard dropped. A
    /// flagged sighting is changed by storing it again, and a sighting that
    /// ended is a record: only
    /// [`forget_cleared_sightings_beyond`](Self::forget_cleared_sightings_beyond)
    /// removes it.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn delete_sighting(&mut self, process: &ProcessIdentity) -> Result<(), StoreError>;

    /// Removes the sightings that ended, except the `keep` that ended last
    /// (the order of [`recent_sightings`](Self::recent_sightings)). Sightings
    /// that are still followed are not touched.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn forget_cleared_sightings_beyond(&mut self, keep: usize) -> Result<(), StoreError>;

    /// What was counted below the lease, or `None` when nothing was.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn lease_load(&self, lease: LeaseId) -> Result<Option<LeaseLoad>, StoreError>;

    /// Stores `load`, replacing the one of the same lease.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_lease_load(&mut self, load: &LeaseLoad) -> Result<(), StoreError>;

    /// Removes the loads of the leases that are not active: ended ones, and
    /// ones the store does not know.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn forget_loads_of_inactive_leases(&mut self) -> Result<(), StoreError>;

    /// Every stored load, in lease id order.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails.
    fn lease_loads(&self) -> Result<Vec<LeaseLoad>, StoreError>;

    /// What is kept of each watched thing, one record per name, in the order
    /// of the kinds and by name inside a kind (the order of [`GaugeId`]). A
    /// name nothing was stored for is not listed.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row is not a record a thing could have: a name no thing has, a row of a
    /// level with no row of its thing, or a level row that breaks what its
    /// state owns.
    fn gauge_states(&self) -> Result<Vec<GaugeRecord>, StoreError>;

    /// Stores `record`: where each level of its resource stands, whether it
    /// can be read, when it was last read and what it was judged for,
    /// replacing the record of that name, the rows of its levels with it.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_gauge_state(&mut self, record: &GaugeRecord) -> Result<(), StoreError>;

    /// Removes the record of the thing named `gauge`, and its levels with it;
    /// nothing happens when there is none.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn delete_gauge_state(&mut self, gauge: &GaugeId) -> Result<(), StoreError>;

    /// What is kept of the reaction named `key`: when it was last started and
    /// what it waits for, or `None` when it never ran under terms.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row is not a record a reaction could have.
    fn reaction_run(&self, key: &ReactionKey) -> Result<Option<ReactionRecord>, StoreError>;

    /// Every stored reaction record with its name, in order of the name. Which
    /// of them are still written in the settings is not the store's to say.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row is not a record a reaction could have.
    fn reaction_runs(&self) -> Result<Vec<(ReactionKey, ReactionRecord)>, StoreError>;

    /// Stores `record` under `key`, replacing the one of that name.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_reaction_run(
        &mut self,
        key: &ReactionKey,
        record: &ReactionRecord,
    ) -> Result<(), StoreError>;

    /// When each schedule was first seen in the settings by a daemon, in order
    /// of the name. Which of them are still written is not the store's to say.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row is not a schedule that could have been seen.
    fn schedules(&self) -> Result<Vec<(ScheduleName, Timestamp)>, StoreError>;

    /// Remembers that the schedule `name` was first seen at `first_seen_at`.
    /// A schedule that is already remembered keeps the time it has: only the
    /// first sighting counts.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_schedule(
        &mut self,
        name: &ScheduleName,
        first_seen_at: Timestamp,
    ) -> Result<(), StoreError>;

    /// The keeps that were declared, expired ones included, in order of their
    /// path and then of their owner. Which of them count now is
    /// [`Keeps::in_force`](crate::domain::cleanup::Keeps::in_force)'s.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row is not a keep that could have been declared.
    fn keeps(&self) -> Result<Vec<DeclaredKeep>, StoreError>;

    /// Stores `keep`, replacing the one of the same id, and the one of the
    /// same path and owner: a path has one declaration for each owner.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_keep(&mut self, keep: &DeclaredKeep) -> Result<(), StoreError>;

    /// Removes the keep with this id; nothing happens when there is none.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn delete_keep(&mut self, id: KeepId) -> Result<(), StoreError>;

    /// What the census keeps between runs: the last snapshot, the directories
    /// already reported and the holdings warned about now. All empty before the
    /// first census.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the read fails, or [`StoreError::Corrupt`] when a
    /// row does not map to a value of the census.
    fn census_state(&self) -> Result<CensusState, StoreError>;

    /// Replaces what the census keeps with these: the snapshot of the last run
    /// (the one before it is dropped), the directories reported and the
    /// holdings warned about. The states of the directories of
    /// `Snapshot::reported` are not kept: they answer a question of one run.
    ///
    /// # Errors
    ///
    /// A [`StoreError`] when the write fails.
    fn put_census(
        &mut self,
        snapshot: &Snapshot,
        reported: &Reported,
        warnings: &Warnings,
    ) -> Result<(), StoreError>;
}

/// What the census keeps between runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CensusState {
    /// The snapshot of the last census; none before the first. Its `reported`
    /// is empty: what was asked of the reported directories is not kept.
    pub last: Option<Snapshot>,
    /// The directories already reported, each with the residual it was last
    /// reported at.
    pub reported: Reported,
    /// The holdings warned about now.
    pub warnings: Warnings,
}

/// A durable store that runs closures inside transactions.
pub trait Store: Send + Sync {
    /// Runs `f` in a read transaction and returns what it returns.
    fn read<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static;

    /// Runs `f` in a write transaction: it commits when `f` returns `Ok` and
    /// rolls back when `f` returns `Err`.
    fn write<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&mut dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static;
}
