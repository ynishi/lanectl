//! The store's own thread: it owns the SQLite connection and runs one request
//! at a time.
//!
//! ```text
//!   spawn ──> take <db>.open-lock ──> open (the file, mode 0600, when it is not there;
//!                                          busy_timeout, WAL, synchronous=NORMAL, migrate)
//!               (wait ≤ busy_timeout,      ──> release the lock ──> ready ──> caller
//!                then Busy)
//!         └─> loop: blocking_recv
//!               Run(request) ── cancelled? ── yes ──> discard (nothing ran)
//!                                         └── no ──> request.work(&mut conn)
//!               Shutdown | channel closed ──> close the connection, end
//! ```
//!
//! Blocking calls are correct here: this thread runs outside the async
//! runtime, so waiting on SQLite (or on the channel) stalls nothing else.
//!
//! # Invariants
//!
//! - The connection never leaves this thread; requests bring closures to it.
//! - A database file that this opening makes is made with the mode 0600, from
//!   the first byte: the store holds what the daemon recorded of its settings,
//!   which may include a token. A file that was there is not changed here.
//! - A request whose caller gave up before it was taken is discarded. One
//!   that was taken runs to its commit or rollback, whatever the caller does.
//! - The opening steps run in one process at a time. Two processes opening a
//!   store that does not exist yet would otherwise race: switching to WAL
//!   fails as locked while another connection is open, and both migrations
//!   read schema version 0 and both create the tables. The steps therefore
//!   run while holding an operating-system lock on a file next to the
//!   database (`open_lock`). A lock inside SQLite cannot do this: the switch
//!   to WAL cannot run inside a transaction, so `BEGIN IMMEDIATE` around the
//!   migration would leave that race open. Once the lock is taken, a failed
//!   step is `Open` or `Migrate` as before; a lock held past the busy timeout
//!   is `Busy`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use rusqlite::{Connection, TransactionBehavior};
use rusqlite_migration::{M, Migrations};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

use super::open_lock;
use super::tx::{SqliteTx, classify};
use crate::app::ports::{StoreError, StoreTx};

/// The schema, one file per step, applied in order on every open.
fn migrations() -> Migrations<'static> {
    Migrations::new(vec![
        M::up(include_str!("migrations/0001_initial.sql")),
        M::up(include_str!("migrations/0002_watch.sql")),
        M::up(include_str!("migrations/0003_guard.sql")),
        M::up(include_str!("migrations/0004_health.sql")),
        M::up(include_str!("migrations/0005_cleanup.sql")),
        M::up(include_str!("migrations/0006_guard_enforce.sql")),
        M::up(include_str!("migrations/0007_keeps.sql")),
        M::up(include_str!("migrations/0008_history_indexes.sql")),
        M::up(include_str!("migrations/0009_sighting_place.sql")),
        M::up(include_str!("migrations/0010_reaction_runs.sql")),
        M::up(include_str!("migrations/0011_sighting_origin.sql")),
        M::up(include_str!("migrations/0012_schedules.sql")),
        M::up(include_str!("migrations/0013_gauge_ladder.sql")),
        M::up(include_str!("migrations/0014_daemon_run.sql")),
        M::up(include_str!("migrations/0015_inbox.sql")),
        M::up(include_str!("migrations/0016_keep_idle.sql")),
        M::up(include_str!("migrations/0017_burst_grants.sql")),
        M::up(include_str!("migrations/0018_census.sql")),
        M::up(include_str!("migrations/0019_census_withheld.sql")),
    ])
}

/// The longest busy timeout SQLite takes (`i32::MAX` milliseconds).
const MAX_BUSY: Duration = Duration::from_millis(2_147_483_647);

/// The work of one request, run on the store thread with the connection.
pub(super) type Work = Box<dyn FnOnce(&mut Connection) + Send>;

/// A request, with the flag its caller sets when it gives up.
pub(super) struct Request {
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) work: Work,
}

/// What the thread receives.
pub(super) enum Message {
    Run(Request),
    Shutdown,
}

/// The journal mode SQLite reported after it was asked for WAL.
#[derive(Debug, Error)]
#[error("the database did not switch to WAL; its journal mode is {mode}")]
struct NotWal {
    mode: String,
}

/// Why the thread could not close its connection.
pub(super) type CloseResult = Result<(), rusqlite::Error>;

/// Starts the thread. `ready` gets the result of opening the store.
pub(super) fn spawn(
    path: PathBuf,
    busy_timeout: Duration,
    ready: oneshot::Sender<Result<(), StoreError>>,
    requests: mpsc::Receiver<Message>,
) -> std::io::Result<JoinHandle<CloseResult>> {
    std::thread::Builder::new()
        .name("lanectl-store".into())
        .spawn(move || match open(&path, busy_timeout) {
            Ok(conn) => {
                if ready.send(Ok(())).is_err() {
                    tracing::debug!("the store was opened for a caller that has gone");
                }
                serve(conn, requests)
            }
            Err(error) => {
                if ready.send(Err(error)).is_err() {
                    tracing::debug!("the store failed to open for a caller that has gone");
                }
                Ok(())
            }
        })
}

/// Opens the store with the open lock held, so the opening steps of two
/// processes do not interleave.
fn open(path: &std::path::Path, busy_timeout: Duration) -> Result<Connection, StoreError> {
    let lock = open_lock::acquire(path, busy_timeout)?;
    let opened = open_steps(path, busy_timeout);
    lock.release();
    opened
}

/// The mode of a database file that this store makes: its owner reads and
/// writes it, nobody else does. SQLite makes the `-wal` and `-shm` files with
/// the mode of the database file, so they are private too.
const NEW_FILE_MODE: u32 = 0o600;

/// Makes the database file, private to its owner, when it is not there. A file
/// that is there is left as it is, whatever its mode: tightening what exists is
/// not this thread's to do.
fn create_private(path: &std::path::Path) -> Result<(), StoreError> {
    use std::os::unix::fs::OpenOptionsExt as _;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(NEW_FILE_MODE)
        .open(path)
    {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(StoreError::Open(Box::new(error))),
    }
}

/// The opening steps: the file, busy timeout, WAL, `synchronous`, migration.
fn open_steps(path: &std::path::Path, busy_timeout: Duration) -> Result<Connection, StoreError> {
    create_private(path)?;
    let open_error = |error| classify(error, StoreError::Open);
    let mut conn = Connection::open(path).map_err(open_error)?;
    conn.busy_timeout(busy_timeout.min(MAX_BUSY))
        .map_err(open_error)?;
    let mode: String = conn
        .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))
        .map_err(open_error)?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::Open(Box::new(NotWal { mode })));
    }
    conn.pragma_update(None, "synchronous", "NORMAL")
        .map_err(open_error)?;
    migrations()
        .to_latest(&mut conn)
        .map_err(|error| StoreError::Migrate(Box::new(error)))?;
    Ok(conn)
}

fn serve(mut conn: Connection, mut requests: mpsc::Receiver<Message>) -> CloseResult {
    while let Some(message) = requests.blocking_recv() {
        match message {
            Message::Shutdown => break,
            Message::Run(request) => {
                if request.cancelled.load(Ordering::Acquire) {
                    tracing::debug!("discarded a store request whose caller gave up");
                    continue;
                }
                (request.work)(&mut conn);
            }
        }
    }
    requests.close();
    conn.close().map_err(|(_, error)| error)
}

/// Runs `f` in a deferred transaction, which writes nothing.
pub(super) fn run_read<R>(
    conn: &mut Connection,
    f: impl FnOnce(&dyn StoreTx) -> Result<R, StoreError>,
) -> Result<R, StoreError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(|error| classify(error, StoreError::Begin))?;
    let value = f(&SqliteTx::new(&tx))?;
    tx.commit()
        .map_err(|error| classify(error, StoreError::Commit))?;
    Ok(value)
}

/// Runs `f` in an immediate transaction: commits on `Ok`, rolls back on `Err`.
pub(super) fn run_write<R>(
    conn: &mut Connection,
    f: impl FnOnce(&mut dyn StoreTx) -> Result<R, StoreError>,
) -> Result<R, StoreError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| classify(error, StoreError::Begin))?;
    match f(&mut SqliteTx::new(&tx)) {
        Ok(value) => {
            tx.commit()
                .map_err(|error| classify(error, StoreError::Commit))?;
            Ok(value)
        }
        Err(error) => {
            if let Err(rollback) = tx.rollback() {
                tracing::warn!(
                    %rollback,
                    "rolling back a failed write failed; the next transaction reports it when it begins"
                );
            }
            Err(error)
        }
    }
}
