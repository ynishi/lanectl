//! The file that tells the commands where the daemon's local server listens.
//!
//! The daemon binds its server to `daemon.listen`; with port 0 the operating
//! system chooses the port, so the address a command must reach is known only
//! after the bind. The daemon writes it here, and a command reads it back.
//!
//! ```text
//!   daemon, server bound ── write(state dir, addr) ──> <state dir>/daemon.addr.<pid>.tmp  "127.0.0.1:53124\n"
//!                                                          └── rename ──> <state dir>/daemon.addr
//!   command ── read(state dir) ──> no file ──> None (no daemon)
//!                              └─> "127.0.0.1:53124" ──parse──> Some(SocketAddr)
//!   daemon, stopping ── remove(state dir) ──> daemon.addr gone (a missing file is fine)
//! ```
//!
//! # Invariants
//!
//! - Only the daemon that holds the instance lock
//!   ([`instance_lock`](super::instance_lock)) writes the file, after its server
//!   is bound, and removes it when it stops. The file is beside `daemon.lock`.
//! - A write goes to a temporary file of its own name in the same directory
//!   and is renamed onto `daemon.addr`, so a reader sees the old file or the
//!   new one, never part of one. A temporary file is removed when the write
//!   fails, as far as that can be done.
//! - A file left by a daemon that crashed names an address nobody answers; a
//!   command treats that like no daemon. The file is a hint where to look, not
//!   a sign that a daemon runs: that is the lock's to say.
//! - The address is that of the bound server, so its host is a loopback host
//!   ([`ListenAddr`] is the rule); [`socket_addr`] is the one place a
//!   [`ListenAddr`] becomes a [`SocketAddr`] to bind.
//! - The blocking file work runs on the blocking pool, never on the async
//!   runtime.
//!
//! # Errors
//!
//! - [`DaemonAddrError::Write`], [`DaemonAddrError::Read`],
//!   [`DaemonAddrError::Remove`]: the file could not be written, read or
//!   removed (no permission, a directory in its place). Fix the state
//!   directory.
//! - [`DaemonAddrError::NotAnAddress`]: the file holds something that is not
//!   an address. Something other than the daemon wrote it; remove it, and the
//!   next daemon writes it again.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::domain::listen::{ListenAddr, LoopbackHost};

/// The file name of the address inside the state directory.
pub const ADDR_FILE: &str = "daemon.addr";

/// Why the address file could not be used.
#[derive(Debug, Error)]
pub enum DaemonAddrError {
    /// The address could not be written.
    #[error("the daemon's address could not be written to {path}")]
    Write {
        /// The file that could not be written.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: io::Error,
    },
    /// The address file could not be read.
    #[error("the daemon's address file {path} could not be read")]
    Read {
        /// The address file.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: io::Error,
    },
    /// The address file could not be removed.
    #[error("the daemon's address file {path} could not be removed")]
    Remove {
        /// The address file.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: io::Error,
    },
    /// The address file holds something that is not an address.
    #[error("the daemon's address file {path} does not hold an address")]
    NotAnAddress {
        /// The address file.
        path: PathBuf,
    },
}

/// The socket address of `listen`: 127.0.0.1 or ::1, with its port.
pub fn socket_addr(listen: ListenAddr) -> SocketAddr {
    let ip = match listen.host() {
        LoopbackHost::V4 => IpAddr::V4(Ipv4Addr::LOCALHOST),
        LoopbackHost::V6 => IpAddr::V6(Ipv6Addr::LOCALHOST),
    };
    SocketAddr::new(ip, listen.port())
}

/// Writes `addr` as the address of the daemon of `state_dir`, replacing the
/// one there.
///
/// # Errors
///
/// [`DaemonAddrError::Write`] when the file cannot be written or renamed.
pub async fn write(state_dir: &Path, addr: SocketAddr) -> Result<(), DaemonAddrError> {
    let target = state_dir.join(ADDR_FILE);
    let temporary = state_dir.join(format!("{ADDR_FILE}.{}.tmp", std::process::id()));
    let text = format!("{addr}\n");
    on_pool(
        target,
        move |target| put(target, &temporary, &text),
        |path, source| DaemonAddrError::Write { path, source },
    )
    .await
}

/// The address the daemon of `state_dir` wrote; `None` when there is no file.
///
/// # Errors
///
/// [`DaemonAddrError::Read`] when the file is there and cannot be read, and
/// [`DaemonAddrError::NotAnAddress`] when what it holds is not an address.
pub async fn read(state_dir: &Path) -> Result<Option<SocketAddr>, DaemonAddrError> {
    let path = state_dir.join(ADDR_FILE);
    let text = on_pool(path.clone(), take, |path, source| DaemonAddrError::Read {
        path,
        source,
    })
    .await?;
    text.map(|text| {
        text.trim()
            .parse::<SocketAddr>()
            .map_err(|_| DaemonAddrError::NotAnAddress { path })
    })
    .transpose()
}

/// Removes the address file of `state_dir`. A file that is not there is not
/// an error.
///
/// # Errors
///
/// [`DaemonAddrError::Remove`] when the file is there and cannot be removed.
pub async fn remove(state_dir: &Path) -> Result<(), DaemonAddrError> {
    on_pool(state_dir.join(ADDR_FILE), drop_file, |path, source| {
        DaemonAddrError::Remove { path, source }
    })
    .await
}

/// Runs `work` on `path` on the blocking pool; a task that could not finish
/// is `lost`'s error for `path`.
async fn on_pool<T: Send + 'static>(
    path: PathBuf,
    work: impl FnOnce(PathBuf) -> Result<T, DaemonAddrError> + Send + 'static,
    lost: fn(PathBuf, io::Error) -> DaemonAddrError,
) -> Result<T, DaemonAddrError> {
    let kept = path.clone();
    tokio::task::spawn_blocking(move || work(path))
        .await
        .map_err(|error| lost(kept, io::Error::other(error)))?
}

/// Writes `text` to `temporary` and renames it onto `target`; on a failure the
/// temporary file is removed. Blocks, so it runs on the blocking pool.
fn put(target: PathBuf, temporary: &Path, text: &str) -> Result<(), DaemonAddrError> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in write)"
    let written = std::fs::write(temporary, text);
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in write)"
    let renamed = written.and_then(|()| std::fs::rename(temporary, &target));
    renamed.map_err(|source| {
        // Best effort: the write has failed already, and that is what is told.
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in write)"
        let _ = std::fs::remove_file(temporary);
        DaemonAddrError::Write {
            path: target,
            source,
        }
    })
}

/// The text of the file at `path`, or `None` when it is not there. Blocks.
fn take(path: PathBuf) -> Result<Option<String>, DaemonAddrError> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in read)"
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(DaemonAddrError::Read { path, source }),
    }
}

/// Removes the file at `path`; one that is not there is fine. Blocks.
fn drop_file(path: PathBuf) -> Result<(), DaemonAddrError> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in remove)"
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(DaemonAddrError::Remove { path, source }),
    }
}
