//! Space on the disk: what holds it, what may be taken back, in which order,
//! and how much is wanted.
//!
//! The target is the whole machine below a root (the home by default),
//! narrowed by Allow and Deny rules. Inside what is allowed, everything whose
//! loss can be undone may be taken, in an order of deletion; only what cannot
//! be had again (git work that git does not have elsewhere) is never taken.
//!
//! ```text
//!   Scope { root, Allow/Deny rules, protection } ──verdict / entry──> what a walk may enter and take
//!        │
//!   the walk (an adapter) ──> Occupant { location, kind, size, touched, Recoverable }
//!        │                       Recoverable::of(kind, allowance, holds_denied, GitState)
//!        ▼
//!   Assessment::of(occupants, Standing { claims, keeps }, resources, staleness, now)
//!        ├─> Candidate { Deletable, Band, claim }    Band: Stale < Idle < Recent < Kept < Claimed
//!        └─> Guarded { occupant, Irreplaceable }      never selected
//!        │
//!   Need::of(recover_above, free, pressure) ──> amount
//!        │
//!   select(id, need, candidates) ──> Selection { picked, total, Fill::{Nothing | Met | Unmet} }
//!        │
//!   each picked: (a claimed one only while its run is held) ──> RemovalOutcome
//!        Removal::record ──> Removal + SpaceEvent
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
//!   where the content of a kind comes from                       Kind::origin
//!   whether losing an occupant can be undone                     Recoverable::of, GitState::judge
//!   an irreplaceable occupant is never deletable                 Occupant::classify (Deletable has no other constructor)
//!   what holds an irreplaceable occupant is guarded too          Assessment::of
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
//! - A keep and a claim lower the priority of an occupant; they never make it
//!   impossible to take. Under a critical pressure a kept or a claimed
//!   occupant may go, a claimed one only while the run that claims it is held.
//! - An irreplaceable occupant (uncommitted or unpushed work, a stash, ignored
//!   local files in a work tree, a fact that could not be read, something of
//!   unknown origin no rule names, or something that holds a denied place) is
//!   never selected, at any pressure.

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
pub use kind::{Kind, Origin};
pub use location::{InvalidLocation, Location};
pub use marks::{Claim, KeepMark, Standing};
pub use need::{Need, Pressure};
pub use occupant::{
    Classified, Deletable, GitFact, GitState, Guarded, IgnoredEntries, Irreplaceable, Occupant,
    Recoverable,
};
pub use removal::{Removal, RemovalOutcome, Skip, Trouble};
pub use resource::{Resource, ResourceName, surplus};
pub use scope::{
    Allowance, DenyWhy, Effect, Entry, Glob, InvalidRule, Pattern, Rule, Scope, Verdict,
};
pub use selection::{Candidate, Fill, Selection, select};
