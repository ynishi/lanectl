//! The lock that lets one process at a time run the store's opening steps.
//!
//! ```text
//!   <db>.open-lock ── create if missing ──> try_lock ── held by another? ── sleep, retry until the deadline
//!                                              │                                └─ past it ──> StoreError::Busy(LockWait)
//!                                              └─ taken ──> OpenLock ── the opening steps ── release
//! ```
//!
//! # Invariants
//!
//! - The lock is the operating system's lock on the file (`File::try_lock`),
//!   so it is released when the process ends, even by a crash; a stale lock
//!   file left on disk locks nothing.
//! - The lock file is left in place after the lock is released: removing it
//!   would race with a process that has just opened it.
//! - Waiting blocks the store's own thread only; it never runs on the async
//!   runtime.
//!
//! # Errors
//!
//! [`StoreError::Open`]: the lock file could not be created or locked.
//! [`StoreError::Busy`]: another process held the lock past the deadline; the
//! source is a `LockWait` naming the file and how long it waited.

use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::app::ports::StoreError;

/// How long to sleep between two tries of the lock.
const RETRY: Duration = Duration::from_millis(5);

/// Another process held the lock past the deadline.
#[derive(Debug, Error)]
#[error("waited {waited:?} for {path} while another process was opening the store")]
struct LockWait {
    path: PathBuf,
    waited: Duration,
}

/// The lock file could not be made or locked.
#[derive(Debug, Error)]
#[error("the open lock {path} could not be taken")]
struct LockFailed {
    path: PathBuf,
    #[source]
    source: io::Error,
}

/// The held lock. Release it with [`OpenLock::release`].
#[derive(Debug)]
pub(super) struct OpenLock {
    file: File,
    path: PathBuf,
}

/// The lock file next to `db`: its path with `.open-lock` added.
pub(super) fn lock_path(db: &Path) -> PathBuf {
    let mut path = db.as_os_str().to_os_string();
    path.push(".open-lock");
    PathBuf::from(path)
}

fn failed(path: &Path, source: io::Error) -> StoreError {
    StoreError::Open(Box::new(LockFailed {
        path: path.to_path_buf(),
        source,
    }))
}

/// Takes the open lock of `db`, waiting at most `deadline`. Blocks.
pub(super) fn acquire(db: &Path, deadline: Duration) -> Result<OpenLock, StoreError> {
    let path = lock_path(db);
    let file = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|source| failed(&path, source))?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(OpenLock { file, path }),
            Err(TryLockError::Error(source)) => return Err(failed(&path, source)),
            Err(TryLockError::WouldBlock) => {
                let waited = started.elapsed();
                if waited >= deadline {
                    return Err(StoreError::Busy(Box::new(LockWait { path, waited })));
                }
                std::thread::sleep(RETRY.min(deadline.saturating_sub(waited)));
            }
        }
    }
}

impl OpenLock {
    /// Releases the lock. A failure is only logged: closing the file, which
    /// follows at once, releases it too.
    pub(super) fn release(self) {
        if let Err(error) = self.file.unlock() {
            tracing::warn!(%error, path = %self.path.display(), "unlocking the open lock failed; closing the file releases it");
        }
    }
}
