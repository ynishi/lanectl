//! The lock that lets one daemon run for a state directory.
//!
//! ```text
//!   <state dir>/daemon.lock ── create if missing ──> try_lock ── held by another handle? ──> AlreadyRunning
//!                                                       │
//!                                                       └─ taken ──> InstanceLock ── kept while the daemon runs ── drop ──> released
//! ```
//!
//! # Invariants
//!
//! - This lock is the one thing that decides whether a daemon may start. The
//!   beat row of the store is only a record of the daemon that last ran, and
//!   is never consulted for that.
//! - The lock is the operating system's lock on the open file
//!   (`File::try_lock`), so it is released when the [`InstanceLock`] is
//!   dropped and when the process ends, even by a crash. A `daemon.lock` file
//!   left on disk locks nothing. The handle is close-on-exec, so a command the
//!   daemon starts does not keep the lock; between its fork and its exec the
//!   child still holds a copy, so for that moment the lock outlives a drop.
//! - The file is never removed: removing it would race with a daemon that has
//!   just opened it.
//! - The blocking file work runs on the blocking pool, never on the async
//!   runtime, and never waits: a lock that is held is refused at once.
//!
//! # Errors
//!
//! - [`InstanceLockError::AlreadyRunning`]: another handle holds the lock, so a
//!   daemon already runs for this state directory. Nothing is wrong; do not
//!   start a second one.
//! - [`InstanceLockError::Io`]: the file could not be created or locked (no
//!   permission, a directory in its place, a file system without locks). Fix
//!   the state directory.

use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

/// The file name of the lock inside the state directory.
pub const LOCK_FILE: &str = "daemon.lock";

/// Why the lock could not be taken.
#[derive(Debug, Error)]
pub enum InstanceLockError {
    /// A daemon already holds the lock for this state directory.
    #[error("a daemon already holds {path}")]
    AlreadyRunning {
        /// The lock file.
        path: PathBuf,
    },
    /// The lock file could not be made or locked.
    #[error("the lock {path} could not be taken")]
    Io {
        /// The lock file.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: io::Error,
    },
}

/// The held lock. Dropping it releases the lock.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

/// Takes the lock of the state directory `state_dir`, without waiting.
///
/// The directory must exist ([`assemble`](super::assemble()) makes it).
///
/// # Errors
///
/// [`InstanceLockError::AlreadyRunning`] when the lock is held, and
/// [`InstanceLockError::Io`] when the file cannot be made or locked.
pub async fn acquire(state_dir: &Path) -> Result<InstanceLock, InstanceLockError> {
    let path = state_dir.join(LOCK_FILE);
    let on_pool = path.clone();
    tokio::task::spawn_blocking(move || take(on_pool))
        .await
        .map_err(|error| InstanceLockError::Io {
            path,
            source: io::Error::other(error),
        })?
}

/// Opens the file and tries the lock. Blocks, so it runs on the blocking pool.
fn take(path: PathBuf) -> Result<InstanceLock, InstanceLockError> {
    let opened = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path);
    let file = match opened {
        Ok(file) => file,
        Err(source) => return Err(InstanceLockError::Io { path, source }),
    };
    match file.try_lock() {
        Ok(()) => Ok(InstanceLock { _file: file }),
        Err(TryLockError::WouldBlock) => Err(InstanceLockError::AlreadyRunning { path }),
        Err(TryLockError::Error(source)) => Err(InstanceLockError::Io { path, source }),
    }
}

// The tests are in `tests/instance_lock.rs`, a test program of its own. The
// unit tests of this crate start child processes, and a child forked while the
// lock file is open holds the lock until it execs, so a lock test in the same
// program would sometimes find the lock still held after it was dropped.
