//! The ports of the ledger: reading the disk for what holdings hold, and asking
//! a container engine which volumes are in use.
//!
//! ```text
//!   DiskLedgerProbe
//!     measure(root)        ──> Read<Bytes>          what the root takes (blocks, links not followed)
//!     last_written(root)   ──> Read<LastWritten>    the newest write below the root, to a depth the adapter limits
//!     keep_relation(root, keeps) ──> Vec<KeepRelation>   one per keep, by path components
//!     survey(scan, holdings, top, reported, at) ──> Snapshot
//!         the largest directories under the scan roots, each placed against the roots of the
//!         holdings (the deepest wins) with the listed directory it lies in; the size of each
//!         root; a DirState for each directory already reported
//!
//!   ContainerEngine
//!     volumes_in_use(engine, volumes) ──> Read<Busy>   which of the named volumes a container uses
//! ```
//!
//! # Invariants
//!
//! - The adapter compares the paths, and answers with the domain's values
//!   ([`Placement`](crate::domain::census::Placement),
//!   [`DirState`](crate::domain::census::DirState),
//!   [`KeepRelation`]); the domain compares no path text.
//! - A size or a time that could not be read is [`Read::Failed`], never zero and
//!   never missing: not knowing is not an empty directory.
//! - An error that stops one directory from being read does not stop the walk:
//!   the directory is put in the snapshot's `unreadable`, so the census says it
//!   could not tell, instead of being short of it.
//! - A size counts the blocks a root takes, not the length of its files, so a
//!   sparse disk image counts what it takes. Links are not followed.
//! - Both ports only read. [`DiskLedgerProbe`] has no way to remove, and
//!   [`ContainerEngine`] only asks which volumes are in use; what removes is a
//!   sweep, which passes the same gates as any other.
//! - A method is `async` and does not block the polling thread: an adapter that
//!   has to walk the disk or wait for a program moves that to a thread meant
//!   for it. Dropping the future abandons the read and loses nothing.

use core::num::NonZeroU16;
use std::future::Future;

use crate::domain::census::{CensusRoot, DirPath, Snapshot};
use crate::domain::cleanup::{Keep, KeepRelation, ToolProgram};
use crate::domain::health::Bytes;
use crate::domain::holding::{Busy, HoldingRoot, LastWritten, Volumes};
use crate::domain::ids::HoldingName;
use crate::domain::time::Timestamp;
use crate::domain::worktree::Read;

/// Reads the file system for the ledger. Bound beside [`Probe`](super::Probe) on
/// the adapter that reads the disk, and used by the census and by the clean of
/// holdings.
pub trait DiskLedgerProbe: Send + Sync {
    /// The bytes allocated below `root` (blocks, not the length of the files: a
    /// sparse disk image counts what it takes), links not followed.
    /// [`Read::Failed`] when `root` or something below it could not be read.
    fn measure(&self, root: &HoldingRoot) -> impl Future<Output = Read<Bytes>> + Send;

    /// The newest modification time below `root`, to a depth the adapter limits;
    /// [`LastWritten::Empty`] when nothing below it has a time.
    fn last_written(&self, root: &HoldingRoot) -> impl Future<Output = Read<LastWritten>> + Send;

    /// One [`KeepRelation`] for each of `keeps`, in order, by path components:
    /// the keep is the root or contains it, is inside it, is apart from it, or
    /// could not be read. Used by the clean of holdings only.
    fn keep_relation(
        &self,
        root: &HoldingRoot,
        keeps: &[Keep],
    ) -> impl Future<Output = Vec<KeepRelation>> + Send;

    /// The census walk: the `top` largest directories under `scan`, to the depth
    /// the adapter limits, each placed against `holdings` (the deepest root wins)
    /// with the nearest listed directory it lies in; the size of each root of
    /// `holdings` and the listed directory it lies in (none when the root is
    /// itself listed); the directories that could not be read; and a
    /// [`DirState`](crate::domain::census::DirState) for each directory of
    /// `reported`. The snapshot is stamped `at`.
    fn survey(
        &self,
        scan: &[CensusRoot],
        holdings: &[(HoldingName, HoldingRoot)],
        top: NonZeroU16,
        reported: &[DirPath],
        at: Timestamp,
    ) -> impl Future<Output = Snapshot> + Send;
}

/// Asks a container engine which volumes are in use. Bound only where a
/// container store is reclaimed.
pub trait ContainerEngine: Send + Sync {
    /// Which of `volumes` a container uses now. [`Read::Failed`] when the engine
    /// is not there, does not answer in time, ends with a failure, or says
    /// something that cannot be read as an answer.
    fn volumes_in_use(
        &self,
        engine: &ToolProgram,
        volumes: &Volumes,
    ) -> impl Future<Output = Read<Busy>> + Send;
}
