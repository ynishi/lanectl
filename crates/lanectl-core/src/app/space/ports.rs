//! What the reclaim of space needs from the outside world.
//!
//! ```text
//!   Walker       walk(scope)        ──> Walked { found, unreadable }   the resources below the root, by the scope's rules
//!   GitFacts     tracked(place)     ──> Read<u32>                      how many files in a resource git tracks
//!   Remove       remove(Deletable)  ──> RemovalOutcome                 by file descriptor; never a link, never another device
//!   DiskFree     free(place)        ──> Bytes                          the free space of the volume (statfs)
//!   ClaimSource  claims()           ──> [Claim]                        the claims of lanes' runs in force
//!   KeepSource   keeps(now)         ──> [KeepMark]                     the keeps in force
//!   RunHold      hold(claim) / release(held)                           the queue hold of the run a claim names
//!   SpaceIds     selection_id / removal_id / claim_id
//! ```
//!
//! # Invariants
//!
//! - An adapter translates the outside world's words (paths, git's output, the
//!   markers of a build) into the domain's values, and judges nothing: whether
//!   an occupant may be taken is the domain's.
//! - The walker reports resources of a [`Kind`] only: a directory of no kind
//!   (a work tree, a clone, a source directory) is only walked through, and a
//!   file is never reported.
//! - The walker asks the scope ([`Scope::entry`]) before it goes into any
//!   directory and ([`Scope::verdict`]) before it reports anything, so a denied
//!   place is never entered; it does not follow a link, does not cross to
//!   another device, and counts a file with several links once in an occupant.
//! - The removal port takes a [`Deletable`] only, so an irreplaceable occupant
//!   cannot reach it.
//! - Whatever could not be read is said so (`unreadable`, [`Read::Failed`]
//!   from [`GitFacts`], an error of [`DiskFree`]), never a zero.
//! - [`RunHold`] holds the run a claim names in the queue, as a cleaning holds
//!   a workspace; it answers `None` when the run is in use or the hold could not
//!   be taken. Its futures need not be `Send`: it is driven inside the use
//!   case that holds the `App` it uses.

use std::future::Future;

use thiserror::Error;

use crate::app::ports::SourceError;
use crate::domain::health::Bytes;
use crate::domain::space::{
    Claim, ClaimId, Deletable, KeepMark, Kind, Location, RemovalId, RemovalOutcome, Scope,
    SelectionId,
};
use crate::domain::time::Timestamp;
use crate::domain::worktree::Read;

/// One resource the walk found in what the scope allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Where it is.
    pub location: Location,
    /// What it is, as the markers beside it say.
    pub kind: Kind,
    /// The space its blocks take (a file with several links counted once).
    pub size: Bytes,
    /// The newest time anything in it was written.
    pub touched: Timestamp,
    /// Whether a place inside it is denied (and was not entered).
    pub holds_denied: bool,
    /// Whether a git work tree lies inside it (an entry named `.git` at any
    /// level below it).
    pub holds_work_tree: bool,
}

/// What a walk found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Walked {
    /// The occupants, in no order the use case relies on.
    pub found: Vec<Found>,
    /// The places that could not be read.
    pub unreadable: Vec<Location>,
}

/// Walks what a scope allows.
pub trait Walker: Send + Sync {
    /// The resources below the root of `scope` that it allows: the children
    /// of the root are listed, each is matched against the rules, and the
    /// directories of no kind are walked through.
    fn walk(&self, scope: &Scope) -> impl Future<Output = Walked> + Send;
}

/// Reads what git says of a resource directory.
pub trait GitFacts: Send + Sync {
    /// How many files at or below `at` git tracks: zero when no repository
    /// holds `at`, or when `at` is not there any more; [`Read::Failed`] when
    /// it could not be read.
    fn tracked(&self, at: &Location) -> impl Future<Output = Read<u32>> + Send;
}

/// Removes an occupant.
pub trait Remove: Send + Sync {
    /// Removes `target` and everything below it, by file descriptor, without
    /// following a link or crossing to another device.
    fn remove(&self, target: &Deletable) -> impl Future<Output = RemovalOutcome> + Send;
}

/// Why the free space could not be read.
#[derive(Debug, Error)]
#[error("the free space at {at} could not be read")]
pub struct DiskFreeError {
    /// The place whose volume was asked about.
    pub at: Location,
    /// Why.
    #[source]
    pub source: SourceError,
}

/// Reads the free space of a volume.
pub trait DiskFree: Send + Sync {
    /// The space free to the user lanectl runs as, on the volume that holds
    /// `at`.
    ///
    /// # Errors
    ///
    /// [`DiskFreeError`] when it could not be read.
    fn free(&self, at: &Location) -> impl Future<Output = Result<Bytes, DiskFreeError>> + Send;
}

/// Why the claims or the keeps could not be read.
#[derive(Debug, Error)]
#[error("the {what} could not be read")]
pub struct MarksError {
    /// What: the claims or the keeps.
    pub what: &'static str,
    /// Why.
    #[source]
    pub source: SourceError,
}

/// The claims of lanes' runs in force. A lane's run makes one at its start
/// and releases it at its end; this port is how the reclaim learns of them.
pub trait ClaimSource: Send + Sync {
    /// The claims in force.
    ///
    /// # Errors
    ///
    /// [`MarksError`] when they could not be read.
    fn claims(&self) -> impl Future<Output = Result<Vec<Claim>, MarksError>> + Send;
}

/// No claim at all: what the reclaim reads until lanes make claims.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoClaims;

impl ClaimSource for NoClaims {
    async fn claims(&self) -> Result<Vec<Claim>, MarksError> {
        Ok(Vec::new())
    }
}

/// The keeps in force.
pub trait KeepSource: Send + Sync {
    /// The places of the keeps in force at `now`.
    ///
    /// # Errors
    ///
    /// [`MarksError`] when they could not be read.
    fn keeps(
        &self,
        now: Timestamp,
    ) -> impl Future<Output = Result<Vec<KeepMark>, MarksError>> + Send;
}

/// Holds the run a claim names while what it claims is removed.
pub trait RunHold {
    /// What a hold that was taken is: given back to [`RunHold::release`].
    type Held;

    /// Holds the run of `claim`: `None` when it is in use or could not be
    /// held.
    fn hold(&self, claim: &Claim) -> impl Future<Output = Option<Self::Held>>;

    /// Ends a hold that [`RunHold::hold`] took.
    fn release(&self, held: Self::Held) -> impl Future<Output = ()>;
}

/// Fresh ids for the things of a reclaim that have a life.
pub trait SpaceIds: Send + Sync {
    /// A new selection id.
    fn selection_id(&self) -> SelectionId;

    /// A new removal id.
    fn removal_id(&self) -> RemovalId;

    /// A new claim id.
    fn claim_id(&self) -> ClaimId;
}
