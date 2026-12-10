//! What the reclaim of space needs from the outside world.
//!
//! ```text
//!   Walker       walk(scope)              ──> Walked { found, unreadable }   the resources from the starts of the scope
//!                present(places)          ──> [bool]                         one look each: still a directory there
//!                work_tree_below(place)   ──> Read<bool>                     a `.git` a few levels below it
//!                measure(scope, places)   ──> [Read<Bytes>]                  the blocks of each, for a survey that asks
//!   FoundCache   load() / save(Discovery)                                    what the last walk found, kept in the state directory
//!   GitFacts     tracked(place)           ──> Read<u32>                      how many files in a resource git tracks
//!   Remove       remove(Deletable)        ──> RemovalOutcome                 by file descriptor; never a link, never another device
//!   DiskFree     free(place)              ──> Bytes                          the free space of the volume (statfs)
//!   ClaimSource  claims()                 ──> [Claim]                        the claims of lanes' runs in force
//!   KeepSource   keeps(now)               ──> [KeepMark]                     the keeps in force
//!   RunHold      hold(claim) / release(held)                                 the queue hold of the run a claim names
//!   SpaceIds     selection_id / removal_id / claim_id
//! ```
//!
//! # Invariants
//!
//! - An adapter translates the outside world's words (paths, git's output, the
//!   markers of a build) into the domain's values, and judges nothing: whether
//!   an occupant may be taken is the domain's.
//! - The walker reports resources of a [`Kind`] only: a directory of no kind
//!   (a work tree, a clone, a source directory) is only walked through, a
//!   file is never reported, and a resource is never entered.
//! - The walker starts at [`Scope::starts`], asks the scope ([`Scope::entry`])
//!   before it goes into any directory and ([`Scope::verdict`]) before it
//!   reports anything, so a denied place is never entered; it does not follow
//!   a link and does not cross to another device. It measures nothing: a
//!   resource is told by its name and a marker beside it, and its age by one
//!   look at a few places a tool writes when it uses it.
//! - Only [`Walker::measure`] reads every file of a resource, and only a
//!   survey that asks for sizes calls it.
//! - The removal port takes a [`Deletable`] only, so an irreplaceable occupant
//!   cannot reach it.
//! - Whatever could not be read is said so (`unreadable`, [`Read::Failed`]
//!   from [`GitFacts`] and from the walker, an error of [`DiskFree`]), never a
//!   zero.
//! - A [`FoundCache`] that cannot be read answers nothing, as if none had
//!   been kept: a walk is made. One that cannot be written is a warning.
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
    /// What it is, as its name and the markers beside it say.
    pub kind: Kind,
    /// The newest time written of the few places of it that a tool writes
    /// when it uses it (the directory itself among them).
    pub touched: Timestamp,
    /// Whether a place inside it may be closed: told from the rules and its
    /// path ([`Scope::closes_inside`]), never by a look inside.
    pub holds_denied: bool,
    /// Whether an entry named `.git` lies directly in it.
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

/// Walks what a scope allows, and looks at what it found.
pub trait Walker: Send + Sync {
    /// The resources that `scope` allows, from its starts: each directory is
    /// listed, a directory is a resource by its name and a marker in the same
    /// listing, a resource is not entered, and the directories of no kind are
    /// walked through.
    fn walk(&self, scope: &Scope) -> impl Future<Output = Walked> + Send;

    /// For each of `places`, in order, whether a directory (not a link) is
    /// still there: one look each. What could not be looked at is taken to be
    /// there; its removal says what it is.
    fn present(&self, places: Vec<Location>) -> impl Future<Output = Vec<bool>> + Send;

    /// Whether an entry named `.git` lies at `at` or in a directory a few
    /// levels below it, by listing them; [`Read::Failed`] when one could not
    /// be listed. A place that is not there holds none.
    fn work_tree_below(&self, at: &Location) -> impl Future<Output = Read<bool>> + Send;

    /// The space each of `places` takes (its blocks, a file with several
    /// links counted once, nothing on another device, no place `scope`
    /// closes entered), in the order given; [`Read::Failed`] for one that
    /// could not be read. It reads every file: only a survey that asks for
    /// sizes calls it.
    fn measure(
        &self,
        scope: &Scope,
        places: Vec<Location>,
    ) -> impl Future<Output = Vec<Read<Bytes>>> + Send;
}

/// What one discovery walk found, kept for the reclaims after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    /// When the walk was made.
    pub made: Timestamp,
    /// The scope it was made for, as text: one kept for another scope is not
    /// used.
    pub scope: String,
    /// What it found, less what was removed since.
    pub found: Vec<Found>,
}

/// Keeps what the last discovery walk found.
pub trait FoundCache: Send + Sync {
    /// What was kept; `None` when nothing was, or when it could not be read.
    fn load(&self) -> impl Future<Output = Option<Discovery>> + Send;

    /// Keeps `discovery` in place of what was kept.
    fn save(&self, discovery: &Discovery) -> impl Future<Output = ()> + Send;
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
