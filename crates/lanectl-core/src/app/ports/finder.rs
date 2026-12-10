//! The workspace finder port: finding the work trees under the directories the
//! user named (rule R-U1, decision DEC-12).
//!
//! ```text
//!   find(roots, skip, protection)
//!        ──> Discovery { found: [WorkspaceKey], unreadable: [ScanDir], roots: WalkedRoots }   (never fails)
//!        for each root, a walk below it for directories that directly hold an entry
//!        called `.git` (a directory, or a file, as a linked work tree has); before it enters
//!        a directory, the root included: entrance(protection.standing_of(dir))
//! ```
//!
//! # Invariants
//!
//! - A workspace found is a version-control work tree root: a directory that
//!   directly holds an entry called `.git`. A marker file of a recipe
//!   (`Cargo.toml`) does not make a workspace; it only makes a place inside
//!   one.
//! - Each directory is spelled the way [`WorkspaceInspector::locate`] spells a
//!   workspace (the canonical path), so a work tree that a job was run in and
//!   one the walk found are one key, and two spellings of one directory are
//!   one.
//! - The walk does not follow a link, never leaves the root it started from,
//!   does not go into `.git` or `node_modules`, and stops at a depth the
//!   adapter limits and documents. After it finds a work tree root it goes on
//!   below it only to find work tree roots nested in it (a
//!   `<repo>/trees/<name>`), and only there it also does not go into a
//!   directory whose name is in `skip` (the names of the output directories
//!   recipes name): above every work tree such a name is an ordinary folder
//!   (`<root>/build/project`).
//! - What could not be read is never taken for nothing found: a directory the
//!   walk could not read or could only partly list (or a root that is not
//!   there or not a directory) is in [`Discovery::unreadable`]. It is not
//!   searched for work trees and is not itself a found one, so a work tree in
//!   or below it is not a workspace of the run through the walk; a workspace a
//!   job was run in is known from the record and is judged on its own.
//! - The walk does not enter a place the operating system protects: before
//!   it enters a directory, the root included, it asks
//!   [`entrance`](crate::domain::protected::entrance) with the `protection` it
//!   is given, and a directory that is not open is not entered. A protected
//!   place below a root is excluded by rule and is not in
//!   [`Discovery::unreadable`]: that list says the discovery is incomplete,
//!   which stops every sweep, and only what could not be told belongs there
//!   (a directory when the home is not known, or a root that is not walked).
//! - [`Discovery::roots`] has one entry for each root asked, walked or not,
//!   spelt as written and, when it could be made, the way a key is spelt, so
//!   the use case can tell a workspace under a root from one that is not, and
//!   from one under a root that could not be walked ([`Discovery::reach`]).
//! - [`WorkspaceFinder::find`] does not fail and does not block the polling
//!   thread; an adapter moves its walk to a thread meant for blocking.
//!   Dropping its future loses nothing, since it only reads.
//!
//! [`WorkspaceInspector::locate`]: super::WorkspaceInspector::locate

use std::future::Future;

use crate::domain::cleanup::{ArtifactDir, Discovery, ScanDir};
use crate::domain::protected::Protection;

/// Finds the work trees under the roots.
pub trait WorkspaceFinder: Send + Sync {
    /// The work tree roots found below each of `roots` (and the roots
    /// themselves, when they are one), the directories that could not be
    /// read or were not entered, and the roots as they were walked. `skip`
    /// names the directories the walk does not go into below a work tree it
    /// found, besides `.git` and `node_modules`, which it never goes into.
    /// `protection` says which places of the disk are not entered.
    fn find(
        &self,
        roots: &[ScanDir],
        skip: &[ArtifactDir],
        protection: &Protection,
    ) -> impl Future<Output = Discovery> + Send;
}
