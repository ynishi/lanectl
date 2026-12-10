//! The port of the census: the walk of the disk that lists the largest
//! directories.
//!
//! ```text
//!   DiskLedgerProbe
//!     survey(scan, protection, top, reported, at) ──> Snapshot
//!         the largest directories under the scan roots, each with the listed directory it
//!         lies in; what could not be read; what it did not look at because `protection`
//!         says it must not; a DirState for each directory already reported
//! ```
//!
//! # Invariants
//!
//! - The adapter compares the paths, and answers with the domain's values
//!   ([`TopDir::parent`](crate::domain::census::TopDir::parent),
//!   [`DirState`](crate::domain::census::DirState)); the domain compares no
//!   path text.
//! - What could not be read is never a smaller number: an error that stops one
//!   directory from being read does not stop the walk, and the directory is put
//!   in the snapshot's `unreadable`, so the census says it could not tell,
//!   instead of being short of it.
//! - A directory the census must not enter is never opened, listed or read: the
//!   adapter asks the one judgement of the domain
//!   ([`entrance`](crate::domain::census::entrance)) before it enters a directory
//!   and looks at nothing of a protected place but the directory itself. It is a
//!   [`Withheld`](crate::domain::census::Withheld) of the snapshot, apart from
//!   `unreadable`, which is for what was tried and failed. With
//!   [`Protection::HomeUnknown`] no scan root is walked, and each is withheld.
//! - A size counts the blocks a directory takes, not the length of its files,
//!   so a sparse disk image counts what it takes. Links are not followed.
//! - The port only reads: it has no way to remove.
//! - The method is `async` and does not block the polling thread: an adapter
//!   that has to walk the disk moves that to a thread meant for it. Dropping
//!   the future abandons the walk and loses nothing.

use core::num::NonZeroU16;
use std::future::Future;

use crate::domain::census::{CensusRoot, DirPath, Protection, Snapshot};
use crate::domain::time::Timestamp;

/// Walks the file system for the census. Bound beside [`Probe`](super::Probe)
/// on the adapter that reads the disk.
pub trait DiskLedgerProbe: Send + Sync {
    /// The census walk: the `top` largest directories under `scan`, to the depth
    /// the adapter limits, each with the nearest listed directory it lies in;
    /// the directories that could not be read; the directories it did not look
    /// at because `protection` says it must not (each a
    /// [`Withheld`](crate::domain::census::Withheld), which is not an unreadable
    /// one); and a [`DirState`](crate::domain::census::DirState) for each
    /// directory of `reported`. The snapshot is stamped `at`.
    fn survey(
        &self,
        scan: &[CensusRoot],
        protection: &Protection,
        top: NonZeroU16,
        reported: &[DirPath],
        at: Timestamp,
    ) -> impl Future<Output = Snapshot> + Send;
}
