//! The guard's rules: which processes are heavy builds, which of them no lease
//! covers, how such a process is followed, and how many builds run below a
//! lease.
//!
//! A process is looked at in four steps, each a pure function of the one
//! before:
//!
//! ```text
//!   [ProcessSeen]   one listing of the process table, made by an adapter
//!        │ classify_all (once per listing)
//!        ▼
//!   Classified      the class of each process and the tree of the listing
//!        │ judge (with the reaped Queue and where the processes work)
//!        ▼
//!   verdicts        Covered | NotJudged | Unknown | Stray, per process
//!        ├─ lease_loads ──> entries per lease ──> LeaseLoad::observe
//!        └─ Sighting::step ──> the next Sighting, the StopKind to ask for (enforce only)
//!                              and the WatchEvent to record
//!           Sighting::stop_answered(StopOutcome) ──> the next Sighting and the WatchEvent
//!
//!   Classified ── busy (with where the processes work and a WorkspaceGroup)
//!        └─> Busy | Idle | Unknown: whether a process may be writing in a workspace
//! ```
//!
//! Submodules, one per decision:
//!
//! - `seen`: a process as one listing showed it ([`ProcessSeen`]).
//! - `pattern`: the shape of a command that a rule looks for ([`ProcessPattern`]).
//! - `classify`: what each process is, by the recipes (R-G1) ([`classify_all`]).
//! - `judge`: which build entries no lease covers (R-G2 to R-G5) ([`judge`]).
//! - `load`: how many builds run below a lease (R-G10) ([`lease_loads`]).
//! - `busy`: whether a process that may write is in a group of workspaces
//!   (R-C5), for the cleanup ([`busy`]).
//! - `sighting`: following a stray from first sight to the end, and deciding
//!   when to ask it to stop (R-G6 to R-G9) ([`Sighting::step`]).
//! - `stop`: how a process is asked to stop and what came of it ([`StopKind`],
//!   [`StopOutcome`]).
//!
//! # Invariants
//!
//! - Nothing here reads the process table, the file system or the clock. What
//!   a listing holds, where a process works and what time it is come in as
//!   arguments.
//! - Each decision has one entry point. A caller matches on the value it
//!   returns and does not rebuild the decision from the data behind it:
//!   classification happens in [`classify_all`] and nowhere else, judging in
//!   [`judge`], whether a workspace may be written to in [`busy`], and the
//!   state of a sighting changes only in [`Sighting::step`],
//!   [`Sighting::stop_answered`] and [`Sighting::switch_off`]. Whether a
//!   process is asked to stop is decided by [`Sighting::step`] alone, and which
//!   signal a [`StopKind`] is, is decided by the adapter that sends it.
//! - Nothing here asks a process to stop. A [`StopKind`] is the decision that
//!   one is to be asked, handed to whoever does the asking.

mod busy;
mod classify;
mod judge;
mod load;
mod pattern;
mod seen;
mod sighting;
mod stop;

#[cfg(test)]
mod fixtures;

pub use busy::{Busy, Doubt, Unread, Writer, busy};
pub use classify::{Class, Classified, Exemption, MAX_DEPTH, classify_all};
pub use judge::{Coverage, Location, NotJudged, Verdict, Why, judge};
pub use load::{LeaseLoad, lease_loads};
pub use pattern::{InvalidPattern, ProcessPattern};
pub use seen::{Command, ProcessOwner, ProcessSeen};
pub use sighting::{
    ActiveMode, Answered, CommandSummary, GuardMode, GuardPolicy, Observation, Sighting,
    SightingEnd, SightingState, Standing, Step, Stopping, Subject,
};
pub use stop::{StopKind, StopOutcome};
