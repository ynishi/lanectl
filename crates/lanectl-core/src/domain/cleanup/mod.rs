//! Cleaning: which build output may be removed, from which workspaces, and
//! when (rules R-C1, R-C6 to R-C8, decision DEC-11).
//!
//! A cleaning looks only at workspaces lanectl has run a job in, and in them
//! only at the directories a recipe names as its output. The decisions of a
//! cleaning are values of this module; holding a workspace in the queue is the
//! [`Queue`](crate::domain::queue::Queue)'s, and whether a process may be
//! writing there is the guard's ([`busy`](crate::domain::guard::busy)).
//!
//! ```text
//!   job records ──> WorkspaceUse { workspace, last_used }
//!   store + settings ──> Keeps::in_force(now) ──> adapter: KeepRelation of each keep
//!        │                                   ──> KeepAnswer::of
//!        │ plan(use, now, idle_after, scope, Inspection::Done(Findings { keep, volume, busy }))
//!        │                       (a mode that does not inspect: Inspection::Skipped)
//!        │                                                  ──> Candidate | Keep(reason)
//!        ▼
//!   Queue::hold_for_cleaning(WorkspaceGroup, ..)        (the queue's)
//!        │
//!   adapter: ArtifactCandidate per ArtifactRule of every recipe
//!        │ ArtifactRule::select ──> Remove | Skip(reason)
//!        ▼
//!   measure, remove ──> Removed { recipe, dir, bytes }, Kept ──> the record
//! ```
//!
//! Submodules, one per decision:
//!
//! - `rule`: what a recipe names as output, and what is removed of it
//!   ([`ArtifactRule::select`]).
//! - `keep`: the places whose output must stay, which of them count now, and
//!   what they say of one workspace ([`Keeps::in_force`], [`KeepAnswer::of`]).
//! - `plan`: whether a workspace is a candidate now ([`plan`]).
//! - `mode`: how far a cleaning goes and over which workspaces
//!   ([`CleanMode::effective`], [`CleanScope`]).
//! - `group`: the workspaces held together ([`WorkspaceGroup`]).
//! - `outcome`: what a cleaning leaves in the record ([`Removed`], [`Kept`]).
//!
//! # Invariants
//!
//! - Nothing here touches the file system. What a directory is, whether a
//!   marker stands beside it and which volume a workspace is on are values an
//!   adapter reports.
//! - Each decision has one entry point and a caller matches on its result:
//!   [`plan`] for the workspace, [`ArtifactRule::select`] for each directory,
//!   [`CleanMode::effective`] for the mode, [`Keeps::in_force`] for which keeps
//!   count, [`KeepAnswer::of`] for what they say together.
//! - Only the output a recipe names is ever removed, and the workspace itself
//!   never is.
//! - A workspace that a keep covers, or that has a keep inside it, is not
//!   cleaned. (A keep inside a workspace protects the whole of it for now; see
//!   [`plan`].)

mod group;
mod keep;
mod mode;
mod outcome;
mod plan;
mod rule;

pub use group::WorkspaceGroup;
pub use keep::{
    Declaration, DeclaredKeep, Keep, KeepAnswer, KeepLookup, KeepPath, KeepRef, KeepRelation,
    Keeps, NotDeclared, Unkept,
};
pub use mode::{CleanMode, CleanScope, DiskScope};
pub use outcome::{Kept, Removed};
pub use plan::{
    Findings, Inspection, KeepReason, Plan, VolumeAnswer, VolumeFinding, WorkspaceUse, plan,
};
pub use rule::{
    ArtifactCandidate, ArtifactDir, ArtifactRule, Form, InvalidArtifactRule, MarkerState,
    Selection, SkipReason, TagState,
};
