//! The guard's rules: which processes are heavy builds, which of them no lease
//! covers (and no cleaning), how such a process is followed, and how many
//! builds run below a lease.
//!
//! A process is looked at in four steps, each a pure function of the one
//! before:
//!
//! ```text
//!   [ProcessSeen]   one listing of the process table, made by an adapter
//!        │ classify_all (once per listing)
//!        ▼
//!   Classified      the class of each process and the tree of the listing
//!        │ judge (with the reaped Queue, the holders of its holds, and where the processes work)
//!        ▼
//!   verdicts        Covered (by a lease, or by a cleaning) | NotJudged | Unknown | Stray, per process
//!        ├─ lease_loads ──> entries per lease ──> LeaseLoad::observe
//!        ├─ Descent::of (the scope Tree, the queue's owners, the sightings before the round)
//!        │     └─> BelowTarget: a process below a stray that is a stray too, with its root
//!        └─ Sighting::step ──> the next Sighting, the StopKind to ask for (enforce only)
//!                              and the WatchEvent to record
//!           Sighting::stop_answered(StopOutcome) ──> the next Sighting and the WatchEvent
//!
//!   Classified ── busy (with where the processes work and a WorkspaceGroup)
//!        └─> Busy | Idle | Unknown: whether a process may be writing in a workspace
//!   Classified ── builds_anywhere (with the recipes that stop the asker and the asker's own holders)
//!        └─> None | Running | Unknown: whether a build runs anywhere, whatever the place
//! ```
//!
//! Submodules, one per decision:
//!
//! - `seen`: a process as one listing showed it ([`ProcessSeen`]).
//! - `pattern`: the shape of a command that a rule looks for ([`ProcessPattern`]).
//! - `place`: where a process was found, and what a record keeps of it
//!   ([`Whereabouts`], [`Place`]).
//! - `classify`: what each process is, by the recipes (R-G1), and whether it is
//!   itself a program the user left alone ([`classify_all`]).
//! - `judge`: which build entries no lease covers (R-G2 to R-G5), and which a
//!   cleaning covers (R-U13) ([`judge`]).
//! - `descent`: which processes below a stray are strays too, when the guard
//!   stops a tree (R-T1 to R-T5) ([`Descent::of`]).
//! - `nesting`: whether a `run` is called from inside the slot of another
//!   (R-N1 to R-N3), from the nearest holder `judge` finds ([`Nesting::of`]).
//! - `load`: how many builds run below a lease (R-G10) ([`lease_loads`]).
//! - `busy`: whether a process that may write is in a group of workspaces
//!   (R-C5), for the cleanup ([`busy`]).
//! - `anywhere`: whether a build runs anywhere on the machine, whatever the
//!   place (R-U10), for the sweep ([`builds_anywhere`]).
//! - `inside`: how many processes work inside one directory, for the removal of
//!   a worktree and of a work copy ([`Inside::of`]).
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
//!   classification (the order the patterns are tried in included) happens in
//!   [`classify_all`] and nowhere else, whether a command fits a pattern in
//!   [`ProcessPattern::matches`] and its loosened form in
//!   [`ProcessPattern::loosened`], the [`Location`] a judging reads in
//!   [`Whereabouts::location`], judging in
//!   [`judge`], which processes below a stray are strays too in
//!   [`Descent::of`], whether a workspace may be written to in [`busy`], whether
//!   a build runs anywhere in [`builds_anywhere`], and the
//!   state of a sighting changes only in [`Sighting::step`],
//!   [`Sighting::stop_answered`] and [`Sighting::switch_off`]; which holder is
//!   nearest above a process in [`Covers::above`], read by the guard and by
//!   [`Nesting::of`]. Whether a
//!   process is asked to stop is decided by [`Sighting::step`] alone, and which
//!   signal a [`StopKind`] is, is decided by the adapter that sends it.
//! - Nothing here asks a process to stop. A [`StopKind`] is the decision that
//!   one is to be asked, handed to whoever does the asking.
//! - What a lease covers and what a cleaning covers are both covers by
//!   ancestry, decided in [`judge`] in one place. A process below the holder of
//!   a cleaning (a tool the cleaning runs) is covered in every guard mode, makes
//!   no sighting and is never asked to stop, and belongs to no lease: it is in
//!   no [`LeaseLoad`]. A cleaning that is over covers nothing.
//! - A process below a stray is a stray of its own only through
//!   [`Descent::of`], which carries it as a [`BelowTarget`] and does not change
//!   [`judge`]: a [`Verdict::Stray`] is still a heavy process and nothing else.
//! - [`builds_anywhere`] does not count a build daemon, and does not count what
//!   runs below the holders it is told to ignore (the asking cleaning's own).

mod anywhere;
mod busy;
mod classify;
mod descent;
mod inside;
mod judge;
mod load;
mod nesting;
mod pattern;
mod place;
mod seen;
mod sighting;
mod stop;

#[cfg(test)]
mod fixtures;

pub use anywhere::{BuildsAnywhere, SHOWN, Unsure, Unsures, builds_anywhere};
pub use busy::{Busy, Doubt, Unread, Writer, busy};
pub use classify::{Class, Classified, ExemptStanding, Exemption, MAX_DEPTH, classify_all};
pub use descent::{BelowTarget, Descent, Entry, Prior, Reason, StopScope};
pub use inside::{Inside, InsideDoubt};
pub use judge::{Above, Coverage, Covers, Location, NotJudged, Verdict, Why, judge};
pub use load::{LeaseLoad, lease_loads};
pub use nesting::{Nesting, NestingUnknown};
pub use pattern::{InvalidPattern, InvalidValueFlag, ProcessPattern, check_value_flags};
pub use place::{Absence, Cwd, InvalidCwd, MisfitColumn, NoPlace, Place, PlaceKind, Whereabouts};
pub use seen::{Command, ProcessOwner, ProcessSeen, ProcessUsage, Reach, Resident, TableName};
pub use sighting::{
    ActiveMode, Answered, AskedFate, CommandSummary, Finish, GuardMode, GuardPolicy, Observation,
    Origin, OriginKind, Sighting, SightingEnd, SightingEndKind, SightingState, SightingStateKind,
    Standing, Step, Stopping, Subject,
};
#[cfg(feature = "infra")]
pub(crate) use sighting::{MisfitPart, StatePart, StateParts};
pub use stop::{StopKind, StopOutcome};
