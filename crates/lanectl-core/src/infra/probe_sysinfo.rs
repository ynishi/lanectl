//! The disk, memory and swap reads of the probe port: the disk by `statfs`,
//! memory and swap over `sysinfo` (`MachineProbe` answers the port with these
//! and the memory pressure of [`probe_pressure`](super::probe_pressure)).
//!
//! ```text
//!   disk_free(path)        spawn_blocking ──> statfs(path) ──> blocks available to the user × block size
//!                          ──> Reading::DiskFree { volume: path as given, free }
//!   memory_available()     spawn_blocking ──> System::new + refresh_memory(ram) ──> available_memory(), total_memory()
//!                          ──> Reading::MemoryAvailable { available, total }
//!   swap_used()            spawn_blocking ──> System::new + refresh_memory(swap) ──> used_swap()
//!        each: a fresh read, nothing kept         failure ──> ProbeError (with the cause)
//!   same_volume(workspace, volume)
//!                          spawn_blocking ──> the device of the workspace's path and of the volume's
//!                          path (stat) ──> equal: Same | not: Other; any failure ──> Unknown
//!
//!   each kind has a flag "a read is on its thread":
//!        flag set? ──> ProbeError "the previous read has not returned", no thread started
//!        else      ──> set it, spawn_blocking(work); the thread clears it when `work` returns
//!                      (or panics, or is never run)
//! ```
//!
//! # Invariants
//!
//! - Reading blocks, so every read runs on tokio's blocking pool and the async
//!   side only awaits it. Each call reads afresh; keeping a `System` or a disk
//!   list between calls would make this adapter stateful. The only thing it
//!   keeps is whether a read of each kind is still on its thread.
//! - The disk is read with one `statfs` of the watched path, as `df` reads it:
//!   only how much is free there, at once. No list of volumes is made and the
//!   system is not asked what it could purge (`sysinfo` asks every mounted
//!   volume for its capacity "for important usage", which macOS works out from
//!   its caches and which took longer than the probe's limit, so the disk went
//!   unread while it filled, 2026-12-10).
//! - A read that does not return (a mount that does not answer) holds one
//!   thread, and no more: a caller that gave up on the future and calls again
//!   while that thread is still in the read gets an error, and no second thread
//!   is started. So a dead mount costs one blocked thread and a failed read per
//!   round, never a thread per round.
//! - The flag is cleared by the thread that did the read, when it is done, and
//!   not by the future that awaited it, so dropping the future does not free
//!   the kind while its thread still reads.
//! - The reading is the blocks available to the user lanectl runs as, times
//!   the block size (`df`'s "Avail"), and not the free space of the whole
//!   volume. A path that does not exist is an error, not a guess.
//! - A read that gives no total is an error: a disk that reports no capacity
//!   or a machine that reports no memory is a read that failed, not a
//!   shortage. (Swap in use is zero on a machine with no swap, so no total is
//!   asked of it.)
//! - The name of a disk reading's volume is the watched path as written. Two
//!   paths are on one volume exactly when their files are on one device (the
//!   `st_dev` of each), so a workspace is on the volume of a reading when its
//!   path and the reading's path have the same device. A workspace or a volume
//!   whose path cannot be read, and a read that is still on its thread, are
//!   `Unknown`, which the cleanup treats as "not this volume", never as "this
//!   one". The question has an in-flight flag of its own, so it starts no
//!   second thread while one of its own has not returned, and it never makes a
//!   reading of the disk by the health check fail because a cleaning is asking
//!   at the same moment.
//!
//! # Errors
//!
//! [`ProbeError::Disk`]: the path cannot be read (`statfs` fails), the volume
//! reports no capacity, the previous read of the disk has not returned, or the
//! blocking task failed.
//! [`ProbeError::Memory`] and [`ProbeError::Swap`]: the platform cannot say,
//! reports no total memory, the previous read has not returned, or the blocking
//! task failed. A read that has not returned is a machine problem (a mount that
//! does not answer); the adapter cannot end it, and tries again once it has
//! returned.

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sysinfo::{MemoryRefreshKind, System};
use thiserror::Error;

use crate::app::ports::{ProbeError, SourceError};
use crate::domain::cleanup::VolumeAnswer;
use crate::domain::health::{Bytes, Reading, VolumeName};
use crate::domain::ids::{InvalidName, WorkspaceKey};

/// Whether a read of one kind is still on its thread.
#[derive(Debug, Clone, Default)]
pub(super) struct InFlight(Arc<AtomicBool>);

/// Reads the disk, memory and swap of the machine lanectl runs on. Clones
/// share what each kind has in flight.
#[derive(Debug, Clone, Default)]
pub struct SysinfoProbe {
    disk: InFlight,
    memory: InFlight,
    swap: InFlight,
    volume: InFlight,
}

/// Why a disk could not be read.
#[derive(Debug, Error)]
enum DiskFailure {
    #[error("the volume of the path could not be read")]
    Stat(#[source] nix::Error),
    #[error("the device of the path could not be read")]
    Device(#[source] io::Error),
    #[error("the volume at {} reports no capacity", .0.display())]
    NoCapacity(PathBuf),
    #[error("the path is not usable as a name")]
    Name(#[source] InvalidName),
}

/// Why memory could not be read.
#[derive(Debug, Error)]
enum MemoryFailure {
    #[error("the memory of the machine could not be read")]
    System(#[source] sysinfo::Error),
    #[error("the machine reports no memory")]
    NoTotal,
}

/// The blocking task did not return a result.
#[derive(Debug, Error)]
#[error("the blocking read did not finish")]
struct TaskFailed(#[source] tokio::task::JoinError);

/// A read of this kind was started earlier and its thread has not returned.
#[derive(Debug, Error)]
#[error("the previous read has not returned yet, so no new one was started")]
struct StillReading;

/// Clears an [`InFlight`] flag when dropped: when the read returns, when it
/// panics, and when the pool drops the work without running it.
struct Clear(Arc<AtomicBool>);

impl Drop for Clear {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// The bytes of `blocks` blocks of `size` bytes, or `None` when a count does
/// not fit (a count the platform gives as a signed or narrower number).
fn bytes_of<B, S>(blocks: B, size: S) -> Option<u64>
where
    u64: TryFrom<B> + TryFrom<S>,
{
    let blocks = u64::try_from(blocks).ok()?;
    let size = u64::try_from(size).ok()?;
    blocks.checked_mul(size)
}

/// Reads the free space of the volume that holds `path`, with one `statfs` of
/// it, as `df` does. Blocks.
fn read_disk(path: &Path) -> Result<Reading, DiskFailure> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    let stat = nix::sys::statfs::statfs(path).map_err(DiskFailure::Stat)?;
    let total = bytes_of(stat.blocks(), stat.block_size()).unwrap_or(0);
    if total == 0 {
        return Err(DiskFailure::NoCapacity(path.to_path_buf()));
    }
    let available = bytes_of(stat.blocks_available(), stat.block_size()).unwrap_or(0);
    let volume = VolumeName::new(path.to_string_lossy().into_owned()).map_err(DiskFailure::Name)?;
    Ok(Reading::DiskFree {
        volume,
        free: Bytes::new(available),
    })
}

/// The device the file at `path` is on. Blocks.
fn device_of(path: &Path) -> Result<u64, DiskFailure> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    std::fs::metadata(path)
        .map(|metadata| metadata.dev())
        .map_err(DiskFailure::Device)
}

/// Whether the workspace is on the volume named `volume`: its path and the
/// volume's path are on one device. Blocks.
fn on_volume(workspace: &Path, volume: &VolumeName) -> Result<VolumeAnswer, DiskFailure> {
    let here = device_of(workspace)?;
    let there = device_of(Path::new(volume.as_str()))?;
    Ok(if here == there {
        VolumeAnswer::Same
    } else {
        VolumeAnswer::Other
    })
}

/// Reads the memory available to programs. Blocks.
fn read_memory() -> Result<Reading, MemoryFailure> {
    let mut system = System::new().map_err(MemoryFailure::System)?;
    system.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
    if system.total_memory() == 0 {
        return Err(MemoryFailure::NoTotal);
    }
    Ok(Reading::MemoryAvailable {
        available: Bytes::new(system.available_memory()),
        total: Bytes::new(system.total_memory()),
    })
}

/// Reads the swap in use. Blocks.
fn read_swap() -> Result<Reading, MemoryFailure> {
    let mut system = System::new().map_err(MemoryFailure::System)?;
    system.refresh_memory_specifics(MemoryRefreshKind::nothing().with_swap());
    Ok(Reading::SwapUsed(Bytes::new(system.used_swap())))
}

/// Runs a blocking read on the blocking pool, unless the previous read that
/// `in_flight` stands for is still on its thread: then it is an error and no
/// thread is started. The flag is set before the thread is asked for and
/// cleared by the thread, so the future being dropped leaves it set until the
/// read is really over. The probe of memory pressure
/// ([`probe_pressure`](super::probe_pressure)) reads under the same rule.
pub(super) async fn blocking<T, E>(
    in_flight: &InFlight,
    work: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, SourceError>
where
    T: Send + 'static,
    E: std::error::Error + Send + Sync + 'static,
{
    if in_flight.0.swap(true, Ordering::AcqRel) {
        return Err(Box::new(StillReading));
    }
    let clear = Clear(Arc::clone(&in_flight.0));
    let task = tokio::task::spawn_blocking(move || {
        let _clear = clear;
        work()
    });
    match task.await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(Box::new(error)),
        Err(error) => Err(Box::new(TaskFailed(error))),
    }
}

/// The reads [`MachineProbe`](super::assemble::MachineProbe) answers
/// [`Probe`](crate::app::ports::Probe) with, but for the memory pressure,
/// which the operating system reports and `sysinfo` does not read.
impl SysinfoProbe {
    /// The free space of the volume that holds `path`.
    ///
    /// # Errors
    ///
    /// [`ProbeError::Disk`], as the module document lists.
    pub async fn disk_free(&self, path: &Path) -> Result<Reading, ProbeError> {
        let at = path.to_path_buf();
        blocking(&self.disk, move || read_disk(&at))
            .await
            .map_err(|source| ProbeError::Disk {
                path: path.to_path_buf(),
                source,
            })
    }

    /// The memory available and the total memory.
    ///
    /// # Errors
    ///
    /// [`ProbeError::Memory`], as the module document lists.
    pub async fn memory_available(&self) -> Result<Reading, ProbeError> {
        blocking(&self.memory, read_memory)
            .await
            .map_err(ProbeError::Memory)
    }

    /// The swap in use.
    ///
    /// # Errors
    ///
    /// [`ProbeError::Swap`], as the module document lists.
    pub async fn swap_used(&self) -> Result<Reading, ProbeError> {
        blocking(&self.swap, read_swap)
            .await
            .map_err(ProbeError::Swap)
    }

    /// Whether `workspace` is on the volume named `volume`.
    pub async fn same_volume(&self, workspace: &WorkspaceKey, volume: &VolumeName) -> VolumeAnswer {
        let (path, volume) = (PathBuf::from(workspace.as_str()), volume.clone());
        match blocking(&self.volume, move || on_volume(&path, &volume)).await {
            Ok(answer) => answer,
            Err(error) => {
                tracing::warn!(%error, %workspace, "which volume a workspace is on could not be told");
                VolumeAnswer::Unknown
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_are_counted_in_bytes_and_a_count_that_does_not_fit_is_none() {
        assert_eq!(bytes_of(10_u64, 4096_u32), Some(40_960));
        assert_eq!(bytes_of(10_u64, -1_i64), None);
        assert_eq!(bytes_of(u64::MAX, 2_u32), None);
    }

    #[tokio::test]
    async fn the_free_space_is_what_df_says_of_the_path() {
        let here = std::env::temp_dir();
        let Reading::DiskFree { volume, free } =
            SysinfoProbe::default().disk_free(&here).await.unwrap()
        else {
            panic!("a disk reading was expected");
        };
        assert_eq!(volume.as_str(), here.to_string_lossy());
        let stat = nix::sys::statfs::statfs(&here).unwrap();
        let df = bytes_of(stat.blocks_available(), stat.block_size()).unwrap();
        // The two reads are a moment apart, and the machine writes meanwhile.
        assert!(
            free.get().abs_diff(df) < 1 << 30,
            "{} against {df}",
            free.get()
        );
    }

    #[tokio::test]
    async fn the_root_volume_can_be_read_and_has_a_name() {
        let reading = SysinfoProbe::default()
            .disk_free(Path::new("/"))
            .await
            .unwrap();
        let Reading::DiskFree { volume, free } = reading else {
            panic!("a disk reading was expected");
        };
        assert!(!volume.as_str().is_empty());
        assert!(
            free.get() > 0,
            "a machine that runs this test has free space"
        );
    }

    #[tokio::test]
    async fn a_path_that_does_not_exist_is_an_error_and_not_a_reading() {
        let error = SysinfoProbe::default()
            .disk_free(Path::new("/definitely/not/a/path/for/lanectl"))
            .await
            .unwrap_err();
        assert!(matches!(error, ProbeError::Disk { .. }), "{error:?}");
        assert!(std::error::Error::source(&error).is_some());
    }

    #[tokio::test]
    async fn a_workspace_is_on_the_volume_a_disk_reading_of_its_path_names_and_not_on_another() {
        let here = tokio::fs::canonicalize(std::env::temp_dir()).await.unwrap();
        let key = WorkspaceKey::new(here.to_str().unwrap()).unwrap();
        let probe = SysinfoProbe::default();
        let Reading::DiskFree { volume, .. } = probe.disk_free(&here).await.unwrap() else {
            panic!("a disk reading was expected");
        };
        assert_eq!(probe.same_volume(&key, &volume).await, VolumeAnswer::Same);
        // `/dev` is a file system of its own on macOS (devfs) and on Linux
        // (devtmpfs).
        let elsewhere = VolumeName::new("/dev").unwrap();
        assert_eq!(
            probe.same_volume(&key, &elsewhere).await,
            VolumeAnswer::Other
        );
    }

    #[tokio::test]
    async fn a_workspace_or_a_volume_that_cannot_be_read_is_an_unknown_volume() {
        let probe = SysinfoProbe::default();
        let missing = WorkspaceKey::new("/definitely/not/a/path/for/lanectl").unwrap();
        let root = VolumeName::new("/").unwrap();
        assert_eq!(
            probe.same_volume(&missing, &root).await,
            VolumeAnswer::Unknown
        );
        let here = WorkspaceKey::new("/").unwrap();
        let gone = VolumeName::new("/definitely/not/a/mount/point").unwrap();
        assert_eq!(probe.same_volume(&here, &gone).await, VolumeAnswer::Unknown);
    }

    #[tokio::test]
    async fn memory_and_swap_read_as_their_own_kinds() {
        let probe = SysinfoProbe::default();
        let memory = probe.memory_available().await.unwrap();
        assert!(matches!(
            memory,
            Reading::MemoryAvailable { available, total }
                if available.get() > 0 && total.get() >= available.get()
        ));
        let swap = probe.swap_used().await.unwrap();
        assert!(matches!(swap, Reading::SwapUsed(_)));
    }

    fn is_set(in_flight: &InFlight) -> bool {
        in_flight.0.load(Ordering::Acquire)
    }

    #[tokio::test]
    async fn a_read_that_has_not_returned_is_not_started_again_and_the_kind_is_free_after_it() {
        let in_flight = InFlight::default();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let first = tokio::spawn({
            let in_flight = in_flight.clone();
            async move {
                blocking(&in_flight, move || {
                    let _ = held.recv();
                    Ok::<u8, io::Error>(1)
                })
                .await
            }
        });
        while !is_set(&in_flight) {
            tokio::task::yield_now().await;
        }

        let started = Arc::new(AtomicBool::new(false));
        let second = blocking(&in_flight, {
            let started = Arc::clone(&started);
            move || {
                started.store(true, Ordering::Release);
                Ok::<u8, io::Error>(2)
            }
        })
        .await;

        let error = second.unwrap_err();
        assert!(error.to_string().contains("has not returned"), "{error}");
        assert!(
            !started.load(Ordering::Acquire),
            "no second read was started"
        );
        assert!(is_set(&in_flight), "the first read still holds the kind");

        release.send(()).unwrap();
        assert_eq!(first.await.unwrap().unwrap(), 1);
        assert!(
            !is_set(&in_flight),
            "the thread cleared it when it was done"
        );
        let third = blocking(&in_flight, || Ok::<u8, io::Error>(3)).await;
        assert_eq!(third.unwrap(), 3);
    }

    #[tokio::test]
    async fn a_read_whose_future_was_dropped_keeps_its_kind_until_the_thread_returns() {
        let in_flight = InFlight::default();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let abandoned = tokio::spawn({
            let in_flight = in_flight.clone();
            async move {
                blocking(&in_flight, move || {
                    let _ = held.recv();
                    Ok::<u8, io::Error>(1)
                })
                .await
            }
        });
        while !is_set(&in_flight) {
            tokio::task::yield_now().await;
        }
        abandoned.abort();
        let _ = abandoned.await;
        assert!(is_set(&in_flight), "the thread still reads");

        release.send(()).unwrap();
        while is_set(&in_flight) {
            tokio::task::yield_now().await;
        }
        let after = blocking(&in_flight, || Ok::<u8, io::Error>(2)).await;
        assert_eq!(after.unwrap(), 2);
    }

    /// Starts a read of `in_flight`'s kind that does not return until the
    /// returned sender is used, and waits until its thread holds the kind.
    async fn hold_kind(
        in_flight: &InFlight,
    ) -> (
        std::sync::mpsc::Sender<()>,
        tokio::task::JoinHandle<Result<u8, SourceError>>,
    ) {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let reading = tokio::spawn({
            let in_flight = in_flight.clone();
            async move {
                blocking(&in_flight, move || {
                    let _ = held.recv();
                    Ok::<u8, io::Error>(1)
                })
                .await
            }
        });
        while !is_set(in_flight) {
            tokio::task::yield_now().await;
        }
        (release, reading)
    }

    #[tokio::test]
    async fn a_volume_question_that_has_not_returned_does_not_make_a_disk_reading_fail() {
        let dir = tempfile::tempdir().unwrap();
        let here = tokio::fs::canonicalize(dir.path()).await.unwrap();
        let key = WorkspaceKey::new(here.to_str().unwrap()).unwrap();
        let probe = SysinfoProbe::default();
        let Reading::DiskFree { volume, .. } = probe.disk_free(&here).await.unwrap() else {
            panic!("a disk reading was expected");
        };
        let (release, question) = hold_kind(&probe.volume).await;

        let reading = probe.disk_free(&here).await;
        let again = probe.same_volume(&key, &volume).await;

        assert!(reading.is_ok(), "{reading:?}");
        assert_eq!(
            again,
            VolumeAnswer::Unknown,
            "the question has one thread at a time"
        );
        release.send(()).unwrap();
        question.await.unwrap().unwrap();
        assert_eq!(probe.same_volume(&key, &volume).await, VolumeAnswer::Same);
    }

    #[tokio::test]
    async fn a_disk_reading_that_has_not_returned_does_not_make_a_volume_question_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let here = tokio::fs::canonicalize(dir.path()).await.unwrap();
        let key = WorkspaceKey::new(here.to_str().unwrap()).unwrap();
        let probe = SysinfoProbe::default();
        let Reading::DiskFree { volume, .. } = probe.disk_free(&here).await.unwrap() else {
            panic!("a disk reading was expected");
        };
        let (release, reading) = hold_kind(&probe.disk).await;

        let answer = probe.same_volume(&key, &volume).await;
        let refused = probe.disk_free(&here).await;

        assert_eq!(answer, VolumeAnswer::Same);
        assert!(refused.is_err(), "the disk kind is still held");
        release.send(()).unwrap();
        reading.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_read_that_panics_does_not_keep_its_kind_for_good() {
        let in_flight = InFlight::default();
        let panicked = blocking(&in_flight, || -> Result<u8, io::Error> {
            panic!("planted by the test")
        })
        .await;
        assert!(panicked.is_err());
        assert!(!is_set(&in_flight));
    }
}
