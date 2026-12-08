//! The ports of the ledger: reading the disk for what holdings hold, and asking
//! a container engine which volumes are in use.
//!
//! ```text
//!   DiskLedgerProbe
//!     measure(root)        ──> Read<Bytes>          what the root takes (blocks, links not followed)
//!     last_written(root)   ──> Read<LastWritten>    the newest write below the root, to a depth the adapter limits
//!     keep_relation(root, keeps) ──> Vec<KeepRelation>   one per keep, by path components
//!     root_place(root, others, workspaces) ──> RootPlace  where a root stands (a work copy's, or the directory a
//!         sweep that removes frees): there and a plain directory, apart from `others`, from the known
//!         `workspaces` and from the guarded directories the adapter was built with (the home, lanectl's
//!         settings and state); a classification only, the key of the root is not made here
//!     survey(scan, protection, holdings, top, reported, at) ──> Snapshot
//!         the largest directories under the scan roots, each placed against the roots of the
//!         holdings (the deepest wins) with the listed directory it lies in; the size of each
//!         root; what it did not look at because `protection` says it must not; a DirState for
//!         each directory already reported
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
//! - A directory the census must not enter is never opened, listed or read: the
//!   adapter asks the one judgement of the domain
//!   ([`entrance`](crate::domain::census::entrance)) before it enters a directory
//!   and looks at nothing of a protected place but the directory itself. It is a
//!   [`Withheld`](crate::domain::census::Withheld) of the snapshot, apart from
//!   `unreadable`, which is for what was tried and failed. With
//!   [`Protection::HomeUnknown`] no scan root is walked, and each is withheld.
//! - A size counts the blocks a root takes, not the length of its files, so a
//!   sparse disk image counts what it takes. Links are not followed.
//! - Where a root stands ([`DiskLedgerProbe::root_place`]) is compared by the
//!   adapter too, after it has made the paths canonical (a root written through
//!   a link is the place the link leads to), by components and never by text,
//!   against the other roots, the known workspaces and the guarded directories.
//!   What could not be told is [`RootPlace::Unknown`], never
//!   [`RootPlace::Plain`]. The key a hold and a removal use for the root is not
//!   made here: it is `WorkspaceInspector::resolve_dir`'s alone.
//! - Both ports only read. [`DiskLedgerProbe`] has no way to remove, and
//!   [`ContainerEngine`] only asks which volumes are in use; what removes is a
//!   sweep, which passes the same gates as any other, or the cleaner, which
//!   takes the allowance that [`plan_remove`](crate::domain::holding::plan_remove)
//!   and a hold gave.
//! - A method is `async` and does not block the polling thread: an adapter that
//!   has to walk the disk or wait for a program moves that to a thread meant
//!   for it. Dropping the future abandons the read and loses nothing.

use core::num::NonZeroU16;
use std::future::Future;

use crate::domain::census::{CensusRoot, DirPath, Protection, Snapshot};
use crate::domain::cleanup::{Keep, KeepRelation, ToolProgram};
use crate::domain::health::Bytes;
use crate::domain::holding::{Busy, HoldingRoot, LastWritten, RootPlace, Volumes};
use crate::domain::ids::{HoldingName, WorkspaceKey};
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

    /// Where `root` stands: present and a plain directory (not a link), and
    /// apart from each of `others` (the name and root of every other holding),
    /// from each of `workspaces` (the workspaces lanectl knows, which a root
    /// must not hold or lie inside) and from the guarded directories (the home,
    /// lanectl's settings and its state) the adapter was built with. The paths
    /// are made canonical and compared by components here, never in the domain.
    /// [`RootPlace::Missing`] when nothing is there, [`RootPlace::NotPlainDir`]
    /// for a link or anything else that is not a directory,
    /// [`RootPlace::Overlaps`] when the root is, contains or lies inside another
    /// root or a workspace, or is or contains a guarded directory (or, for the
    /// settings and the state, lies inside one), and [`RootPlace::Unknown`] when
    /// it could not be told. A workspace that is gone is passed over. It says
    /// nothing of the key of the root.
    fn root_place(
        &self,
        root: &HoldingRoot,
        others: &[(HoldingName, HoldingRoot)],
        workspaces: &[WorkspaceKey],
    ) -> impl Future<Output = RootPlace> + Send;

    /// The census walk: the `top` largest directories under `scan`, to the depth
    /// the adapter limits, each placed against `holdings` (the deepest root wins)
    /// with the nearest listed directory it lies in; the size of each root of
    /// `holdings` and the listed directory it lies in (none when the root is
    /// itself listed); the directories that could not be read; the directories
    /// it did not look at because `protection` says it must not (each a
    /// [`Withheld`](crate::domain::census::Withheld), which is not an unreadable
    /// one); and a [`DirState`](crate::domain::census::DirState) for each
    /// directory of `reported`. The snapshot is stamped `at`.
    fn survey(
        &self,
        scan: &[CensusRoot],
        protection: &Protection,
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
