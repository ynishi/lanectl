//! The probe port: reading how much disk, memory and swap the machine has, and
//! how hard the system says the memory is pressed.
//!
//! ```text
//!   disk_free(path)       ──> Reading::DiskFree { volume, free }   the volume that holds `path`
//!   memory_available()    ──> Reading::MemoryAvailable { available, total }   the total is never zero
//!   swap_used()           ──> Reading::SwapUsed(bytes)
//!   memory_pressure()     ──> Reading::MemoryPressure(PressureLevel)   the stage the system reports
//!        each: Err(ProbeError) when the machine would not say
//! ```
//!
//! # Invariants
//!
//! - A reading that could not be taken is an `Err`, never a reading of zero:
//!   zero free bytes is a shortage, and not knowing is not one.
//! - Each method reads afresh: an adapter keeps no earlier reading, so a call
//!   shows the machine as it is now.
//! - The disk reading is the space available to the user lanectl runs as, on
//!   the volume that holds the path, and its
//!   [`VolumeName`](crate::domain::health::VolumeName) is the name the
//!   adapter gives that volume (its mount point). Which volume holds a path is
//!   the adapter's decision, because it needs the file system.
//! - Each method is `async` and does not block the polling thread; an adapter
//!   that has to block moves the read to a thread meant for it. Dropping the
//!   future abandons the read: nothing is lost, because the port only reads,
//!   and the caller may ask again. The caller drops it when the read takes
//!   longer than `timing.probe_timeout`, since a read may never return (a mount
//!   that does not answer). An adapter whose read sits on a thread it cannot
//!   stop does not start another read of that kind while the first one is
//!   still there: it answers with a [`ProbeError`] instead.
//!
//! # Errors
//!
//! [`ProbeError::Disk`], [`ProbeError::Memory`], [`ProbeError::Swap`] and
//! [`ProbeError::Pressure`] say which reading failed and keep why. The health
//! check treats each as "the resource could not be read this time" (rule
//! R-H3), never as a shortage. A read it gave up on after
//! `timing.probe_timeout` is treated the same way. A stage the system gave that
//! is none of the three stages is an error too, and so is a system that has no
//! such reading at all, which the adapter's own doc says for each platform.

use std::future::Future;
use std::path::{Path, PathBuf};

use thiserror::Error;

use super::SourceError;
use crate::domain::health::Reading;

/// Why a resource could not be read.
#[derive(Debug, Error)]
pub enum ProbeError {
    /// The free space of the volume that holds `path` could not be read.
    #[error("the free disk space at {} could not be read", .path.display())]
    Disk {
        /// The path whose volume was asked about.
        path: PathBuf,
        /// Why.
        #[source]
        source: SourceError,
    },
    /// The available memory could not be read.
    #[error("the available memory could not be read")]
    Memory(#[source] SourceError),
    /// The swap in use could not be read.
    #[error("the swap in use could not be read")]
    Swap(#[source] SourceError),
    /// The stage of memory pressure could not be read.
    #[error("the memory pressure could not be read")]
    Pressure(#[source] SourceError),
}

/// Reads the resources of the machine.
pub trait Probe: Send + Sync {
    /// The free space, available to the user lanectl runs as, on the volume
    /// that holds `path`. The reading names the volume.
    ///
    /// # Errors
    ///
    /// [`ProbeError::Disk`] when no volume holds `path`, or the read fails.
    fn disk_free(&self, path: &Path) -> impl Future<Output = Result<Reading, ProbeError>> + Send;

    /// The memory available to programs, and all the memory there is (a limit
    /// may be a share of it). A machine that reports no total is an error.
    ///
    /// # Errors
    ///
    /// [`ProbeError::Memory`] when the read fails.
    fn memory_available(&self) -> impl Future<Output = Result<Reading, ProbeError>> + Send;

    /// The swap in use.
    ///
    /// # Errors
    ///
    /// [`ProbeError::Swap`] when the read fails.
    fn swap_used(&self) -> impl Future<Output = Result<Reading, ProbeError>> + Send;

    /// How hard the system says the memory is pressed: the stage it reports,
    /// which is how the load on the memory is read (the memory available and
    /// the swap in use are capacity).
    ///
    /// # Errors
    ///
    /// [`ProbeError::Pressure`] when the system gives no stage, or one that is
    /// none of the three.
    fn memory_pressure(&self) -> impl Future<Output = Result<Reading, ProbeError>> + Send;
}
