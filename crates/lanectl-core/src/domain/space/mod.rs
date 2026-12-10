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
//!   Scope { root, Allow/Deny rules, protection } ──starts / verdict / entry──> where a walk may look
//!        │
//!   the walk (an adapter) ──> Occupant { location, Kind, touched, Recoverable }   resources only, no size
//!        │                       Recoverable::as_found(kind, holds_denied, holds_work_tree)
//!        │                       kept for the next reclaims while found_fresh(made, now)
//!        ▼
//!   Assessment::of(occupants, Standing { claims }, resources, staleness, now)
//!        ├─> Candidate { Deletable, Band, claim }    Band: Stale < Idle < Recent < Claimed
//!        └─> Guarded { occupant, Irreplaceable }      never selected
//!        │
//!   Need::of(recover_above, free, pressure) ──> amount
//!        │
//!   select(id, need, candidates) ──> Selection { order }
//!        │
//!   each in order, while !need.met_at(free now):   (a claimed one only while its run is held;
//!        a work tree below it and the files git tracks in it asked right before)
//!        ──> RemovalOutcome ── Removal::record(.., freed) ──> Removal + SpaceEvent
//!   SpaceEvent::freed(before, after), SpaceEvent::unmet   statfs before and after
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
//!   where a walk starts                                          Scope::starts
//!   whether a closed place may lie inside a resource             Scope::closes_inside
//!   which family a kind of resource is                           Kind::family
//!   whether a resource is regenerable as it lies                 Recoverable::as_found, Recoverable::of_work_tree,
//!                                                                Recoverable::of_tracked, Recoverable::work_tree_counts
//!   an irreplaceable occupant is never deletable                 Occupant::classify (Deletable has no other constructor)
//!   which copies are beyond a resource's count                   resource::surplus
//!   the band of an occupant                                      Band::of
//!   which bands a pressure may take from                         Pressure::reaches
//!   how much is wanted, and when it is met                       Need::of, Need::amount, Need::met_at
//!   the order of deletion, no occupant twice                     select
//!   how long what a walk found is used                           found_fresh
//!   an outcome becomes an event                                  Removal::record
//!   what was freed, and what is short                            SpaceEvent::freed, SpaceEvent::unmet
//!   a claim begins and ends                                      Claim::begin, Claim::release
//! ```
//!
//! # Invariants
//!
//! - Pure: no file system, process, environment, clock or serialization.
//!   Times, ids and what was read come in as values.
//! - Only a resource of a [`Kind`] is ever an occupant, so a worktree, a
//!   clone, a source file or an arbitrary directory is never selected, at any
//!   pressure. Once its resources are gone, a worktree's source takes little
//!   space, so nothing removes worktrees.
//! - A claim lowers the priority of an occupant; it never makes it impossible
//!   to take. Under a critical pressure a claimed occupant may go, only while
//!   the run that claims it is held. A live lease's claim is the only way to
//!   hold a resource back.
//! - A resource that holds a denied place, and build output or dependencies
//!   with a git work tree directly in them, are never selected, at any
//!   pressure; one that git tracks files in (a committed `dist/`, a vendored
//!   directory), one with a work tree a few levels below, and one where
//!   either could not be read, are skipped when their turn comes, never
//!   removed.
//! - Nothing is measured to choose: an occupant has no size, and the reclaim
//!   stops when the disk says the need is met.

mod assess;
mod band;
mod discovery;
mod event;
mod ids;
mod kind;
mod location;
mod marks;
mod need;
mod occupant;
mod read;
mod removal;
mod resource;
mod scope;
mod selection;

pub use assess::Assessment;
pub use band::{Ages, Band, InvalidAges, Marks, Staleness};
pub use discovery::{FOUND_FRESH_FOR, found_fresh};
pub use event::SpaceEvent;
pub use ids::{ClaimId, RemovalId, SelectionId};
pub use kind::{Family, Kind};
pub use location::{InvalidLocation, Location};
pub use marks::{Claim, Standing};
pub use need::{Need, Pressure};
pub use occupant::{Classified, Deletable, Guarded, Irreplaceable, Occupant, Recoverable};
pub use read::Read;
pub use removal::{Removal, RemovalOutcome, Skip, Trouble};
pub use resource::{Resource, ResourceName, surplus};
pub use scope::{DenyWhy, Effect, Entry, Glob, InvalidRule, Pattern, Rule, Scope, Verdict};
pub use selection::{Candidate, Selection, select};
