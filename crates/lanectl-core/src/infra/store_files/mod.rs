//! The store in plain files: the daemon holds the state in its memory and
//! keeps it in the state directory, one writer, no database.
//!
//! ```text
//!   <state dir>/
//!     state.json                     what must outlive a restart: the live jobs and the active
//!                                    leases, the schedules and the runs of the reactions,
//!                                    the gauges, the sightings, the load of each lease,
//!                                    the push cursor, the last use of each workspace and the
//!                                    last watch seq
//!                                    (written to state.json.tmp, synced, renamed over);
//!                                    of version 2 (the keeps and the inbox an earlier
//!                                    version 2 wrote are read past and dropped)
//!     state.json.v1                  the state.json of version 1 an upgrade found, kept as it was
//!     history/
//!       jobs.000001.jsonl            a job or a lease as it ended: {"job": ..} or {"lease": ..}
//!       events.000001.jsonl          the events of jobs, one per line, in the order they happened
//!       watch.000001.jsonl           the watch events, one per line, with their seq
//!       free.000001.jsonl            the points of the free space of the watched disks, one per line
//!       <stream>.<n>.jsonl.v1        a history file of version 1, set aside by an upgrade, never read
//!
//!   FileStore::open(dir)   a state.json of version 1 ── v1::upgrade ──> what it carries, as version 2
//!                          (see v1 for what is carried and what is dropped), then:
//!                          history (oldest segment first; a later line of the same job or
//!                          lease wins) ── state.json (a live job or lease found ended in the
//!                          history is taken as ended) ──> memory
//!   Store::read(f)         f(&Tx) on the memory
//!   Store::write(f)        f(&mut Tx) on the memory ─┬─ Ok ──> the new history lines appended
//!                                                   │        and synced, then state.json
//!                                                   │        (when it changed) ──> kept
//!                                                   └─ Err, or the files fail ──> undone
//! ```
//!
//! # Invariants
//!
//! - One process writes the files: the daemon, which holds the lock of its
//!   state directory before it opens them. Another command asks the daemon.
//! - A write is atomic in memory: an `Err` of the closure, or a failure to
//!   write the files before any line reached them, leaves the memory as it was
//!   before the write. A failure after its history lines reached the files
//!   reads the memory back from the files, as a restart would; until that
//!   succeeds, every write fails, so a seq the files have is never given again.
//! - The history lines of a write are appended before `state.json` is
//!   replaced, so a crash between the two leaves a job ended in the history and
//!   live in `state.json`, which the next open reads as ended. The limit: the
//!   rest of that one write (a sighting, a schedule, the cursor) is lost.
//! - `state.json` is never half written: it is written beside, synced and
//!   renamed over.
//! - A history file holds at most [`SEGMENT_RECORDS`] lines; when one is full
//!   the next is started, and only the newest [`KEPT_SEGMENTS`] of each stream
//!   are kept. The memory keeps as many records of each stream, and of the
//!   points of the free space only those within
//!   [`FREE_WINDOW`](crate::domain::health::FREE_WINDOW) of the newest. The last use
//!   of each workspace is kept in `state.json`, so it outlives the history
//!   that showed it.
//! - The beat and the run of the daemon, and the holds for a cleaning, live
//!   in memory only: they are the daemon's own and end with it.
//! - A line cut short at the end of the newest history file (a crash in the
//!   middle of an append) is left out with a line in the log; any other line
//!   that is not a record is [`StoreError::Corrupt`].
//! - The closure and the file work run on the blocking pool, never on the
//!   polling thread.
//! - A daemon of version 1 has written state directories that are in use, so
//!   a change of the format of `state.json` or of the history raises the
//!   version and upgrades what an older version wrote; it never reads it as
//!   corrupt. A `state.json` of a version newer than this program's is refused.
//!   A part this version dropped (the keeps, the notes of the inbox) needs no
//!   new version: the state is read past it, and a history line of a kind
//!   this version dropped is read as a retired event.
//!
//! # Errors
//!
//! [`StoreError::Open`] when the files cannot be read, [`StoreError::Corrupt`]
//! when one holds what is not a record, [`StoreError::Write`] when what a write
//! changed cannot be written (nothing of it is kept). An upgrade of version 1
//! fails before anything is read into memory: [`StoreError::Corrupt`] naming
//! `state.json` and the part when a part it carries is not a record, and
//! nothing is renamed or written then.

mod disk;
mod memory;
mod v1;

#[cfg(test)]
mod tests;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::app::ports::{Store, StoreError, StoreTx};

use disk::{Disk, Limits};
use memory::{Data, Tx};

/// The file of the state, in the state directory.
pub const STATE_FILE: &str = "state.json";

/// The directory of the history, in the state directory.
pub const HISTORY_DIR: &str = "history";

/// How many lines a history file holds before the next one is started.
pub const SEGMENT_RECORDS: usize = 10_000;

/// How many history files of each stream are kept, the newest.
pub const KEPT_SEGMENTS: usize = 4;

/// The memory and the files it is kept in.
#[derive(Debug)]
struct Inner {
    data: Data,
    disk: Disk,
}

/// The store of the daemon: its state in memory, kept in the files of the
/// state directory.
#[derive(Debug, Clone)]
pub struct FileStore {
    inner: Arc<Mutex<Inner>>,
}

impl FileStore {
    /// Reads the state and the history in `dir` into memory; a directory with
    /// neither is an empty store. A store of version 1 is upgraded first
    /// (the module `v1`). Blocking: call it on the blocking pool.
    ///
    /// # Errors
    ///
    /// [`StoreError::Open`] when a file cannot be read, [`StoreError::Corrupt`]
    /// when one holds what is not a record, [`StoreError::Write`] when an
    /// upgrade cannot write its files.
    pub fn open(dir: &Path) -> Result<Self, StoreError> {
        Self::open_within(dir, Limits::DAEMON)
    }

    /// [`FileStore::open`], with the history cut into files of `segment`
    /// lines and `kept` files of each stream kept: for the tests of the
    /// rotation.
    #[cfg(test)]
    fn open_small(dir: &Path, segment: usize, kept: usize) -> Result<Self, StoreError> {
        Self::open_within(dir, Limits { segment, kept })
    }

    fn open_within(dir: &Path, limits: Limits) -> Result<Self, StoreError> {
        v1::upgrade(dir)?;
        let (data, disk) = disk::load(dir, limits)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(Inner { data, disk })),
        })
    }

    /// The state file in `dir`.
    pub fn state_file(dir: &Path) -> PathBuf {
        dir.join(STATE_FILE)
    }
}

impl Store for FileStore {
    fn read<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        let inner = Arc::clone(&self.inner);
        async move {
            tokio::task::spawn_blocking(move || {
                let mut guard = inner.lock().map_err(|_| StoreError::Closed)?;
                let tx = Tx::reading(&mut guard.data);
                f(&tx)
            })
            .await
            .map_err(|error| StoreError::Query(Box::new(error)))?
        }
    }

    fn write<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&mut dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        let store = self.clone();
        async move {
            tokio::task::spawn_blocking(move || store.write_now(|tx| f(tx)))
                .await
                .map_err(|error| StoreError::Query(Box::new(error)))?
        }
    }
}

impl FileStore {
    /// Runs `f` as a write on this thread: [`Store::write`] without the
    /// blocking pool. Blocking.
    fn write_now<F, R>(&self, f: F) -> Result<R, StoreError>
    where
        F: FnOnce(&mut Tx<'_>) -> Result<R, StoreError>,
    {
        let mut guard = self.inner.lock().map_err(|_| StoreError::Closed)?;
        let Inner { data, disk } = &mut *guard;
        disk.catch_up(data)?;
        let mut tx = Tx::writing(data);
        let result = f(&mut tx);
        let undo = tx.finish();
        let kept = result.and_then(|value| disk.persist(data, &undo).map(|()| value));
        match kept {
            Ok(value) => {
                data.trim(disk.kept_records());
                Ok(value)
            }
            Err(error) => {
                undo.apply(data);
                if disk.is_behind()
                    && let Err(reload) = disk.catch_up(data)
                {
                    tracing::warn!(%reload, "could not read the store back after a failed write; the next write tries again");
                }
                Err(error)
            }
        }
    }
}
