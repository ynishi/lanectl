//! Taking disk space back: the survey of what holds it, and the reclaim of it
//! for a need ([`crate::domain::space`] decides; this module reads and acts).
//!
//! ```text
//!   App::clean(CleanRequest { run, pressure, cancel })   (clean.rs: the one entry point of
//!        a disk alert, a schedule and `lanectl clean`)
//!        builds a Need (SpaceSettings::need(free, pressure)) and calls
//!   SpacePorts::reclaim(settings, need, cancel) ──> SpaceReport { removals, skipped, freed, short, events }
//!   SpacePorts::plan(settings, need)            ──> Plan { selection, standing, guarded, unreadable }
//!   SpacePorts::survey(settings, sizes)         ──> Survey { assessment, standing, unreadable, sizes }
//!
//!   ports (ports.rs)    Walker, FoundCache, GitFacts, Remove, DiskFree, ClaimSource, RunHold,
//!                       SpaceIds
//!   bridges (bridge.rs) ProbeDisk (DiskFree over the Probe),
//!                       LeaseClaims (ClaimSource over the live leases),
//!                       QueueHold (RunHold over the queue's hold of a workspace),
//!                       Borrowed (a port of the App, lent)
//! ```
//!
//! # Invariants
//!
//! - An entry point only builds a [`Need`](crate::domain::space::Need), calls
//!   [`SpacePorts::reclaim`] and shows the report; it decides nothing.
//! - A lane's run claims a resource through [`ClaimSource`]: [`LeaseClaims`]
//!   makes the claims from the live leases each time they are asked for, so a
//!   claim begins with a lease's grant and ends with its end, and there is no
//!   second store of them. A claim is the only hold: nothing else puts a
//!   resource later in the order or out of it.

mod bridge;
mod clean;
mod ports;
mod reclaim;

pub use bridge::{Borrowed, LeaseClaims, ProbeDisk, QueueHold};
pub use clean::{
    CleanOutcome, CleanReport, CleanRequest, CleanRun, GuardedItem, HOLDER, PlanView, ReclaimView,
    RemovedItem, SkippedItem, SpaceItem, SurveyView,
};
pub use ports::{
    ClaimSource, Discovery, DiskFree, DiskFreeError, Found, FoundCache, GitFacts, MarksError,
    NoClaims, Remove, RunHold, SpaceIds, Walked, Walker,
};
pub use reclaim::{Plan, SpaceError, SpacePorts, SpaceReport, Survey};
