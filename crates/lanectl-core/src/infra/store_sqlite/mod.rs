//! The store port over one SQLite database, kept on a thread of its own.
//!
//! rusqlite blocks, and its connection is state that lives as long as the
//! store, so the connection is shut inside one thread and the async side only
//! sends it work (the Isle pattern): a [`StoreHandle`] that any task can clone
//! and a [`StoreDriver`] that owns the thread's life.
//!
//! ```text
//!   StoreHandle::write(f) ──bounded mpsc──> [store thread]
//!        │ awaits oneshot                      take request ── caller gave up? ── discard
//!        │                                     BEGIN IMMEDIATE (waits up to busy_timeout)
//!        │                                     f(&mut SqliteTx) ── Ok ──> COMMIT
//!        │                                                      └─ Err ─> ROLLBACK
//!        ◀──────────── result ─────────────────┘
//!   StoreHandle::read(f): the same with BEGIN DEFERRED, and nothing is written
//!   StoreDriver::shutdown(): Shutdown message ──> thread closes the connection ──> join
//!
//!   SQLite: jobs (current state)  leases (current state)  events (append only)
//!           watch_events (append only)  daemon_beat (one row)  daemon_run (one row)
//!           sightings (one row per sighting, kept when it ends)  lease_loads (one row per lease)
//!           gauge_states (one row per watched resource)
//!           cleanings (one row per workspace held for a cleaning)
//!           keeps (one row per keep that `lanectl keep` declared)
//!           inbox (one row per note: an owner and an event of the daemon)  push_cursor (one row)
//!           census_runs (one row)  census_dirs  census_held  census_unreadable  census_withheld  (the last census, replaced whole)
//!           census_reported (one row per directory reported)  holding_warnings (one row per holding warned about)
//! ```
//!
//! # The tables
//!
//! The schema is made by the migration files under `migrations/` only, applied
//! with `rusqlite_migration` every time the store opens. `jobs` and `leases`
//! hold the current state of each record, one row per id, replaced as the
//! domain's transitions return new values. `events` is appended to and never
//! changed: triggers refuse an update or a delete. The daemon's own life is two
//! more tables, added by the second migration: `watch_events` is appended to
//! and never changed, like `events` but about no job, and `daemon_beat` holds
//! one row, the daemon that last started, replaced at each of its rounds. What
//! the guard follows is two more tables, added by the third migration:
//! `sightings` holds one row per sighting of a process outside a lease, keyed by
//! the process (id and start time) and the time the sighting began, so a
//! sighting that ended stays as a record when the same process is a stray again;
//! `lease_loads` holds one row of counts per lease. What the health check
//! follows is one more table, added by the fourth migration: `gauge_states`
//! holds one row per watched resource: whether it is short, whether it can be
//! read, when it was last read and what the row was judged for (the disk's
//! path), replaced after each round that read it and removed when its rule is
//! gone; the events of the health check are rows of `watch_events` like the
//! others. What the cleanup follows is one more table, added by the fifth
//! migration: `cleanings` holds one row per workspace held for a cleaning,
//! keyed by the workspace being cleaned, with every workspace the hold covers,
//! its holder and when it began and ends; a row is removed when the cleaning
//! ends or a reap ends the hold, and what a cleaning did is rows of
//! `watch_events`. The sixth migration changes `sightings` for the guard that
//! stops what it finds: it makes the table again, without the `CHECK` on the
//! state that the third migration gave it (the names are the domain's and the
//! row parser is the one check of them), with the columns that go with the
//! states of a finding that is being asked to stop or refused (the mode a
//! flagged sighting was flagged under, how a process is to be asked, and
//! whether a process that was killed has been seen since), and copies every
//! row, a flagged one as flagged under `shadow`. What `lanectl keep` declared is
//! one more table, added by the seventh migration: `keeps` holds one row per
//! declaration, keyed by a surrogate id, with one row for each path and owner,
//! so the same owner declaring a path again replaces their row and another
//! owner's row stands beside it; the keeps of the settings are not stored, and
//! the events of declaring and taking back are rows of `watch_events`. The
//! eighth migration adds indexes only, for reading the record back by time:
//! `events` and `watch_events` by `(at, seq)`, and `jobs` by `(ended_at, id)`.
//! The ninth migration gives `sightings` the place its process was first seen
//! at: `cwd` and `workspace` (NULL when there is none) and `place`, the name of
//! the domain's `Place`, which a row written before it reads as `not_recorded`.
//! The fourteenth migration adds `daemon_run`, one row written in the same
//! transaction as the beat when a daemon starts: the program the daemon runs
//! (the path it is shown by, and a mark of what the file looked like) and what
//! its settings were built from (the text of the settings file and the
//! `LANECTL_*` variables), or why that was not recorded. The row names the daemon
//! that wrote it by the same holder and start time as its beat. The fifteenth
//! migration adds `inbox` and `push_cursor`: `inbox` holds one note for each
//! owner and each event of the daemon (the owner, the `seq` of the event, when
//! the note was written and when it was read, NULL while it is not), written in
//! the transaction that appends the event and holding no words, and
//! `push_cursor` holds at most one row, the `seq` of the last event the push loop
//! of the daemon has dealt with. A lanectl from before this migration cannot
//! open a store that has it. The sixteenth migration makes `keeps` again with
//! a column `idle`, the span a keep's place may go unused before the daemon
//! removes it, and a `CHECK` that a row has no `until` and `idle` both; the
//! old rows are copied with no `idle`. The seventeenth migration adds the
//! partial index `events_burst_grants` on the `lease_granted` rows whose
//! `detail` is `burst` (a grant above a lane's capacity), and changes no row;
//! like every migration, it keeps a lanectl from before it from opening the
//! store. The eighteenth migration adds what the census keeps between runs:
//! `census_runs` holds at most one row, the time of the last census, with its
//! findings in `census_dirs` (the largest directories, each with its placement
//! against the ledger and the listed directory it lies in), `census_held` (the
//! size of the root of each holding, empty when it could not be read, and the
//! listed directory it lies in) and `census_unreadable` (the directories that
//! could not be read all of); the next census replaces all of them.
//! `census_reported` holds the directories already reported with the residual
//! each was last reported at, and `holding_warnings` the holdings warned about
//! with when each warning entered; every census replaces both whole. The same
//! migration gives `watch_events` the columns `sweep_path` (`free` or
//! `holding`) and `sweep_holding` (the holding that names the sweep), which only
//! the events of a sweep have: a row written before it has neither and reads as
//! a sweep that no holding names. The nineteenth migration adds
//! `census_withheld`, the directories the census did not look at, or not at all
//! of, each with why (`protected`, `short_of_protected` or `home_unknown`); it
//! is replaced whole with the other tables of the census, and it is not
//! `census_unreadable`, which holds the reads that failed. The workspaces
//! lanectl knows are the
//! distinct `workspace` values of `jobs`, and when each was last used is the
//! newest time any of its jobs records.
//!
//! Values with structure are one JSON column each, written from DTOs of this
//! module (`codes`): an owner's evidence (`owner_evidence`,
//! `holder_evidence` of a lease and of the beat: heartbeat only, or the list of
//! processes), a job's work
//! (`work`: the command line, or what a manual hold is for) and how a job
//! ended (`job_end`, and `detail` of a `job_finished` event). They are not
//! child tables because no query looks inside them: they are read and written
//! with their row, whole, and a child table would add a join and a second
//! write to every transition for nothing. Closed sets (states, reasons) are
//! text tags, times are microseconds since the Unix epoch.
//!
//! # Invariants
//!
//! - A read runs in `BEGIN DEFERRED` and a write in `BEGIN IMMEDIATE`, so a
//!   write holds the write lock from its first statement: two processes that
//!   read, decide and write at once are serialized, and the second decides on
//!   what the first wrote (the capacity of a lane cannot be exceeded by a
//!   race).
//! - The connection uses WAL and `synchronous=NORMAL`, and waits up to the
//!   busy timeout of [`Timing`](crate::app::settings::Timing) for a lock.
//! - Dropping the future of a read or a write sets a flag. A request whose
//!   flag is set when the thread takes it is discarded; one already running
//!   commits or rolls back as it would have.
//! - A row is turned into a domain value by `domain::restore`; a row it
//!   refuses is [`StoreError::Corrupt`], never skipped.
//!
//! # Errors
//!
//! - [`StoreError::Open`] / [`StoreError::Migrate`]: the database file cannot
//!   be opened, does not support WAL, or its schema cannot be brought up to
//!   date (a newer lanectl wrote it, or the file is not a lanectl store). Check
//!   the state directory's path and permissions.
//! - [`StoreError::Busy`]: another process held the lock past the busy
//!   timeout. Retrying later is correct; a longer `timing.store_busy_timeout`
//!   waits longer.
//! - [`StoreError::Begin`] / [`StoreError::Query`] / [`StoreError::Commit`]:
//!   SQLite failed at that step; the source says why (a full disk, a
//!   read-only file).
//! - [`StoreError::Corrupt`]: a row holds something no transition writes. The
//!   source names the column.
//! - [`StoreError::Closed`]: the store was shut down, or its thread ended.
//! - [`ShutdownError`]: the connection could not be closed cleanly, or the
//!   thread panicked. Written data is not lost: SQLite's WAL recovers it on
//!   the next open.

mod beat_row;
mod census_row;
mod cleaning_row;
#[macro_use]
mod codes;
mod event_row;
mod gauge_row;
mod inbox_row;
mod job_row;
mod keep_row;
mod lease_row;
mod load_row;
mod open_lock;
mod reaction_row;
mod run_row;
mod schedule_row;
mod sighting_row;
mod thread;
mod tx;
mod watch_row;

#[cfg(test)]
mod burst_tests;
#[cfg(test)]
mod census_tests;
#[cfg(test)]
mod cleanup_tests;
#[cfg(test)]
mod concurrency_tests;
#[cfg(test)]
mod guard_enforce_tests;
#[cfg(test)]
mod guard_tests;
#[cfg(test)]
mod health_tests;
#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod inbox_tests;
#[cfg(test)]
mod keep_idle_tests;
#[cfg(test)]
mod keep_tests;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod open_tests;
#[cfg(test)]
mod origin_tests;
#[cfg(test)]
mod place_tests;
#[cfg(test)]
mod reaction_tests;
#[cfg(test)]
mod run_tests;
#[cfg(test)]
mod schedule_tests;
#[cfg(test)]
mod schema_tests;
#[cfg(test)]
mod sweep_tests;
#[cfg(test)]
mod test_fixtures;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tool_tests;
#[cfg(test)]
mod watch_tests;
#[cfg(test)]
mod work_copy_tests;
#[cfg(test)]
mod worktree_tests;

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

use self::thread::{CloseResult, Message, Request};
use crate::app::ports::{Store, StoreError, StoreTx};
use crate::domain::time::Span;

/// How many requests may wait for the thread before a sender waits too.
const QUEUE_DEPTH: usize = 32;

/// The side of the store that tasks use: cheap to clone, it only sends work
/// to the store thread.
#[derive(Debug, Clone)]
pub struct StoreHandle {
    sender: mpsc::Sender<Message>,
}

/// Owns the store thread. Shut it down with [`StoreDriver::shutdown`]; a
/// driver that is only dropped leaves the thread running until every handle
/// is dropped too, because closing a database is I/O that a `Drop` must not
/// do.
#[derive(Debug)]
pub struct StoreDriver {
    sender: mpsc::Sender<Message>,
    thread: JoinHandle<CloseResult>,
}

/// Why the store did not shut down cleanly.
#[derive(Debug, Error)]
pub enum ShutdownError {
    /// SQLite could not close the connection.
    #[error("the store's connection could not be closed")]
    Close(#[source] rusqlite::Error),
    /// The store thread ended by panicking.
    #[error("the store thread panicked")]
    Panicked,
    /// The task that joins the thread failed.
    #[error("the store thread could not be joined")]
    Join(#[source] tokio::task::JoinError),
}

/// Opens the store at `path`, creating and migrating it when needed, with
/// `busy_timeout` as how long a statement waits for another process's lock.
///
/// # Errors
///
/// [`StoreError::Open`] when the thread cannot start or the file cannot be
/// opened in WAL mode; [`StoreError::Migrate`] when the schema cannot be
/// brought up to date.
pub async fn open(
    path: &Path,
    busy_timeout: Span,
) -> Result<(StoreHandle, StoreDriver), StoreError> {
    let (sender, requests) = mpsc::channel(QUEUE_DEPTH);
    let (ready, opened) = oneshot::channel();
    let busy = Duration::from_micros(busy_timeout.as_micros());
    let thread = thread::spawn(path.to_path_buf(), busy, ready, requests)
        .map_err(|error| StoreError::Open(Box::new(error)))?;
    let driver = StoreDriver {
        sender: sender.clone(),
        thread,
    };
    match opened.await {
        Ok(Ok(())) => Ok((StoreHandle { sender }, driver)),
        Ok(Err(error)) => {
            join_after_failure(driver).await;
            Err(error)
        }
        Err(_) => {
            join_after_failure(driver).await;
            Err(StoreError::Closed)
        }
    }
}

async fn join_after_failure(driver: StoreDriver) {
    if let Err(error) = driver.shutdown().await {
        tracing::warn!(%error, "the store thread did not end cleanly after failing to open");
    }
}

impl StoreDriver {
    /// Stops the store thread after the requests queued before this call,
    /// closes the connection and waits for the thread to end. Requests sent
    /// after this fail with [`StoreError::Closed`].
    ///
    /// # Errors
    ///
    /// [`ShutdownError`] when the connection could not be closed or the thread
    /// did not end normally.
    pub async fn shutdown(self) -> Result<(), ShutdownError> {
        if self.sender.send(Message::Shutdown).await.is_err() {
            tracing::debug!("the store thread had already ended");
        }
        let thread = self.thread;
        let joined = tokio::task::spawn_blocking(move || thread.join())
            .await
            .map_err(ShutdownError::Join)?;
        match joined {
            Ok(closed) => closed.map_err(ShutdownError::Close),
            Err(_) => Err(ShutdownError::Panicked),
        }
    }
}

/// Sets the cancel flag of a request when the caller's future is dropped.
struct GiveUpOnDrop(Arc<AtomicBool>);

impl Drop for GiveUpOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl StoreHandle {
    /// Sends `work` to the thread and waits for what it sends back.
    async fn call<R: Send + 'static>(
        &self,
        work: impl FnOnce(&mut rusqlite::Connection) -> Result<R, StoreError> + Send + 'static,
    ) -> Result<R, StoreError> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let _give_up = GiveUpOnDrop(Arc::clone(&cancelled));
        let (reply, answer) = oneshot::channel();
        let request = Request {
            cancelled,
            work: Box::new(move |conn| {
                if reply.send(work(conn)).is_err() {
                    tracing::debug!("a store request finished after its caller gave up");
                }
            }),
        };
        self.sender
            .send(Message::Run(request))
            .await
            .map_err(|_| StoreError::Closed)?;
        answer.await.map_err(|_| StoreError::Closed)?
    }
}

impl Store for StoreHandle {
    fn read<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        self.call(move |conn| thread::run_read(conn, f))
    }

    fn write<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&mut dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        self.call(move |conn| thread::run_write(conn, f))
    }
}
