//! Cleaning: which build output may be removed, from which workspaces, and
//! when (rules R-C1, R-C6 to R-C8 and R-U1 to R-U3, decisions DEC-11 and
//! DEC-12).
//!
//! A cleaning looks at the workspaces lanectl has run a job in, and at the work
//! trees that lie under the directories the user named as roots
//! (`cleanup.roots`, none by default); in them it looks only at the
//! directories a recipe names as its output. The decisions of a cleaning are
//! values of this module; holding a workspace in the queue is the
//! [`Queue`](crate::domain::queue::Queue)'s, and whether a process may be
//! writing there is the guard's ([`busy`](crate::domain::guard::busy)).
//!
//! ```text
//!   job records ──> WorkspaceUse { workspace, last_used } ──┐
//!   WorkspaceFinder ──> Discovery { found, unreadable } ────┴─ KnownSet::of ──> the known workspaces
//!   store + settings ──> Keeps::in_force(now) ──> adapter: KeepRelation of each keep ──> KeepAnswer::of
//!        │                                   KeepAnswer + WorkspaceGroup ──> Boundaries::of
//!        │ Cleaner::places(workspace, recipes, boundaries) ──> Places { found, unreadable }
//!        │ OutputClock::for_recipes(&Places) ──> ClockRead ─ Ask ─> OutputClockReader ──> OutputSeen
//!        │ Activity { job, output }  ──> CleanTarget { key, activity }
//!        │ plan(target, now, idle_after, scope, Inspection::Done(Findings { keep, volume, busy }))
//!        │                       (a mode that does not inspect: Inspection::Skipped)
//!        │                                         ──> Candidate | Keep(reason) | Nothing
//!        ▼
//!   Queue::hold_for_cleaning(WorkspaceGroup, ..)        (the queue's)
//!        │ the places and the activity again, then plan again
//!   adapter: ArtifactCandidate per ArtifactRule of the recipes at each place
//!        │ ArtifactRule::select ──> Remove | Skip(reason)
//!        ▼
//!   measure, remove ──> Removed { recipe, place, dir, bytes }, Kept ──> the record
//! ```
//!
//! Submodules, one per decision:
//!
//! - `rule`: what a recipe names as output, and what is removed of it
//!   ([`ArtifactRule::select`]).
//! - `place`: where in a workspace a recipe's output is looked for
//!   ([`PlaceDir`], [`Places`]).
//! - `boundary`: the places inside a workspace that a cleaning goes around
//!   ([`Boundaries::of`], [`Boundaries::allows`]).
//! - `keep`: the places whose output must stay, which of them count now, and
//!   what they say of one workspace ([`Keeps::in_force`], [`KeepAnswer::of`]).
//! - `target`: the workspaces a run knows and the one it is thinking of
//!   cleaning ([`KnownSet::of`], [`CleanTarget`]).
//! - `activity`: when a workspace was last used, from its jobs and from when
//!   its output was written ([`OutputClock::for_recipes`], [`Activity::last`]).
//! - `plan`: whether a workspace is a candidate now ([`plan`]).
//! - `mode`: how far a cleaning goes and over which workspaces
//!   ([`CleanMode::effective`], [`CleanScope`]).
//! - `group`: the workspaces held together ([`WorkspaceGroup`]).
//! - `outcome`: what a cleaning leaves in the record ([`Removed`], [`Kept`]).
//!
//! # Invariants
//!
//! - Nothing here touches the file system. What a directory is, whether a
//!   marker stands beside it, which volume a workspace is on, where a work
//!   tree is, whether a boundary is in a directory and when an output was
//!   written are values an adapter reports.
//! - Each decision has one entry point and a caller matches on its result:
//!   [`KnownSet::of`] for which workspaces are known, [`plan`] for the
//!   workspace, [`OutputClock::for_recipes`] for whether the time of the output
//!   is read, [`Activity::last`] for the last use (only [`plan`] calls it),
//!   [`Boundaries::allows`] for whether a directory may be gone into,
//!   [`ArtifactRule::select`] for each directory, [`CleanMode::effective`] for
//!   the mode, [`Keeps::in_force`] for which keeps count, [`KeepAnswer::of`] for
//!   what they say together.
//! - Only the output a recipe names is ever removed, directly in a workspace or
//!   beside the recipe's marker file in a directory below it, and the workspace
//!   itself never is. A directory that holds a boundary is not removed, and the
//!   search for places stops at a boundary (see [`Boundaries`] for why these
//!   are two questions).
//! - A workspace that a keep covers is not cleaned. A keep inside a workspace
//!   is a boundary: the rest of the workspace is cleaned and the kept
//!   directory, and what is in it, stays; so does a work tree that lies inside
//!   this one, one lanectl knows and one it does not (a directory that holds
//!   its own `.git`), which is cleaned only as a workspace of its own.
//! - A work tree under a root that could not be read is not a workspace the run
//!   knows, and a workspace in which a directory could not be read is kept: what
//!   is not known to be unused is not removed.

mod activity;
mod boundary;
mod group;
mod keep;
mod mode;
mod outcome;
mod place;
mod plan;
mod rule;
mod target;

pub use activity::{Activity, ClockRead, LastUse, OutputClock, OutputSeen, UnknownOutputClock};
pub use boundary::{Boundaries, BoundaryAnswer, Passage};
pub use group::WorkspaceGroup;
pub use keep::{
    Declaration, DeclaredKeep, Keep, KeepAnswer, KeepLookup, KeepPath, KeepRef, KeepRelation,
    Keeps, NotDeclared, Unkept,
};
pub use mode::{CleanMode, CleanScope, DiskScope};
pub use outcome::{Kept, Removed};
pub use place::{FoundPlace, InvalidPlaceDir, PlaceDir, PlaceRecipe, Places};
pub use plan::{Findings, Inspection, KeepReason, Plan, VolumeAnswer, VolumeFinding, plan};
pub use rule::{
    ArtifactCandidate, ArtifactDir, ArtifactRule, Form, InvalidArtifactRule, MarkerState,
    Selection, SkipReason, TagState,
};
pub use target::{CleanTarget, Discovery, KnownSet, KnownWorkspace, ScanDir, WorkspaceUse};
