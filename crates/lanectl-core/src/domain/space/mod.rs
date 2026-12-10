//! Space on the disk: what holds it, what may be taken back, in which order,
//! and how much is wanted.
//!
//! The reclaim is resource management. What it removes is regenerable
//! resources only: build output (a cargo `target`, a gradle `build` and
//! `.gradle`), dependencies a package manager installs (`node_modules`, a
//! Python `.venv`) and the caches tools keep (`~/.cargo/registry`,
//! `~/.gradle/caches`, `Library/Caches/*`). It never removes a worktree, a
//! clone, source files or any other directory or file: the walk goes through
//! them to find the resources inside. The Allow and Deny rules below a root
//! (the home by default) say where to look; the [`Kind`]s say what may be
//! removed.
//!
//! ```text
//!   Scope { root, Allow/Deny rules, protection } ──verdict / entry──> where a walk may look
//!        │
//!   the walk (an adapter) ──> Occupant { location, Kind, size, touched, Recoverable }   resources only
//!        │                       Recoverable::of(kind, holds_denied, holds_work_tree, tracked files)
//!        ▼
//!   Assessment::of(occupants, Standing { claims, keeps }, resources, staleness, now)
//!        ├─> Candidate { Deletable, Band, claim }    Band: Stale < Idle < Recent < Kept < Claimed
//!        └─> Guarded { occupant, Irreplaceable }      never selected
//!        │
//!   Need::of(recover_above, free, pressure) ──> amount
//!        │
//!   select(id, need, candidates) ──> Selection { picked, total, Fill::{Nothing | Met | Unmet} }
//!        │
//!   each picked: (a claimed one only while its run is held; tracked files asked again)
//!        ──> RemovalOutcome ── Removal::record ──> Removal + SpaceEvent
//!   SpaceEvent::freed(before, after)                  statfs before and after
//! ```
//!
//! # Rules and their owners
//!
//! Each rule has one owner; nothing else decides it.
//!
//! ```text
//!   rule                                                        owner
//!   default Deny; Deny over Allow; protected places closed;      Scope::verdict, Scope::refusal
//!     outside the root closed
//!   a walk never enters what is denied                           Scope::entry
//!   which family a kind of resource is                           Kind::family
//!   whether a resource is regenerable as it lies                 Recoverable::of, Recoverable::of_tracked
//!   an irreplaceable occupant is never deletable                 Occupant::classify (Deletable has no other constructor)
//!   which copies are beyond a resource's count                   resource::surplus
//!   the band of an occupant                                      Band::of
//!   which bands a pressure may take from                         Pressure::reaches
//!   how much is wanted                                           Need::of, Need::amount
//!   the order of deletion, stopping at the need, no double count select
//!   an outcome becomes an event                                  Removal::record
//!   what was freed                                               SpaceEvent::freed
//!   a claim begins and ends                                      Claim::begin, Claim::release
//! ```
//!
//! # Invariants
//!
//! - Pure: no file system, process, environment, clock or serialization.
//!   Times, ids and what was read come in as values.
//! - Only a resource of a [`Kind`] is ever an occupant, so a worktree, a
//!   clone, a source file or an arbitrary directory is never selected, at any
//!   pressure. Removing worktrees is the separate `worktrees` schedule.
//! - A keep and a claim lower the priority of an occupant; they never make it
//!   impossible to take. Under a critical pressure a kept or a claimed
//!   occupant may go, a claimed one only while the run that claims it is held.
//! - A resource that git tracks files in (a committed `dist/`, a vendored
//!   directory), one whose tracked files could not be read, one that holds a
//!   denied place, and build output or dependencies that hold a git work tree
//!   are never selected, at any pressure.

mod assess;
mod band;
mod event;
mod ids;
mod kind;
mod location;
mod marks;
mod need;
mod occupant;
mod removal;
mod resource;
mod scope;
mod selection;

pub use assess::Assessment;
pub use band::{Ages, Band, InvalidAges, Marks, Staleness};
pub use event::SpaceEvent;
pub use ids::{ClaimId, RemovalId, SelectionId};
pub use kind::{Family, Kind};
pub use location::{InvalidLocation, Location};
pub use marks::{Claim, KeepMark, Standing};
pub use need::{Need, Pressure};
pub use occupant::{Classified, Deletable, Guarded, Irreplaceable, Occupant, Recoverable};
pub use removal::{Removal, RemovalOutcome, Skip, Trouble};
pub use resource::{Resource, ResourceName, surplus};
pub use scope::{DenyWhy, Effect, Entry, Glob, InvalidRule, Pattern, Rule, Scope, Verdict};
pub use selection::{Candidate, Fill, Selection, select};
