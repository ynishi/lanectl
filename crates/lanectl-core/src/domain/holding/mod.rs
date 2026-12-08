//! The ledger of what holds disk space, and the decisions about each holder
//! (requirements REQ-32, REQ-34 and REQ-36, decisions DEC-33 and DEC-34).
//!
//! A holding is a holder of disk space the user wrote down: a kind, a root, and
//! what the kind allows. Whether to reclaim it, where a warned one stands against
//! its cap, and when a warning enters and leaves are pure functions of the
//! holding, what an adapter read of it, and the time.
//!
//! ```text
//!   settings [[holdings]] ──> HoldingParts ──Holding::from_parts──> Holding
//!                                                   Transcript | Log | Cache | ContainerStore | BuildOutput | WorkCopy
//!   settings [[cleanup.sweeps]] ──ParsedSweep::parse──> Plain(Sweep) | PerVolume(VolumeSweep)
//!
//!   Ledger::new(holdings, sweeps) ──> Ledger { holdings, each sweep attached to the holding that names it, free sweeps }
//!        ├─ reclaimable() ──> [Reclaimable]  (cache, container store)       ──┐
//!        ├─ warnable()    ──> [Warnable]     (transcript, log with a cap)   ──┼─ only a Ledger makes them
//!        └─ free_sweeps() ──> [Sweep]        (named by no holding)          ──┘
//!
//!   reclaim:  plan_reclaim(&Reclaimable, &ReclaimFacts, now) ──> Reclaim(Action) | Keep(KeepWhy)
//!               facts read: Reclaimable::needs() (size, last_written, busy) and the keep
//!               Reclaim ──> the sweep gates (Sweep::decide: mode, hold, builds, volume) ──> the program
//!   warning:  plan_warn(&Warnable, &WarnFacts) ──> Over | Between | Under | Unknown(WarnDoubt)
//!               Warnings::step(&Warnable, &WarnVerdict, now) ──> (Warnings, Option<WarnChange>)
//!   removal:  Ledger::removable() ──> [Removable]  (work copy)  ──> only a Ledger makes them
//!               plan_remove(&Removable, &RemoveFacts, now) ──> Candidate(RemoveCandidate) | Keep(StayWhy)
//!               RemoveCandidate::confirm(&HoldReceipt, &RecheckFacts, work_budget, now) ──> Ok(WholeRemoval) | Err(StayWhy)
//!               the owner: WorkOwner::holder_ask() ──> HolderAsk;  HolderEnd::of(&HolderSeen) ──> Active | Ended(at) | Unknown
//!               the root: RootPlace (an answer of the adapter), and the key the adapter spelt
//! ```
//!
//! # Invariants
//!
//! - A kind fixes what a holding may carry. [`Holding::from_parts`] is the one
//!   place that knows which kind takes which field, and the one place a size cap
//!   or a length of time of a holding is checked; every refusal names its key
//!   by a [`HoldingKeyPath`], which the settings layer spells with one function
//!   (`key::holding_key`). lanectl never removes a transcript or a log: neither
//!   takes a sweep, and neither is a [`Reclaimable`].
//! - [`Ledger::new`] is the one place that checks the holdings against each
//!   other and assigns the sweeps. It is called even when no holding is
//!   written, so that a sweep that runs only for the volumes of a container store
//!   is never free. A sweep reclaims for one holding.
//! - A [`Reclaimable`], a [`Warnable`] and a [`Removable`] are made only by the
//!   ledger. A reclaim, a warning and a removal are different questions: a
//!   holding that can be reclaimed is never warned about, and a transcript is
//!   never reclaimed; a work copy is removed whole or left, and is not
//!   reclaimed by a sweep.
//! - [`plan_reclaim`] is the one place that decides whether a holding is
//!   reclaimed, and in what order the reasons are looked at. A doubt keeps the
//!   holding: a keep that could not be read, a fact that was not asked or could
//!   not be read, volumes in use. A container store is reclaimed volume by
//!   volume, and only the volumes the ledger names.
//! - [`plan_warn`] looks at the size alone: a keep does not silence a warning,
//!   because a keep is a word about what is removed and a warning removes
//!   nothing. [`Warnings::step`] is the one place that decides when a warning
//!   enters and leaves, with the marks of the cap as its hysteresis; a size that
//!   is not known neither starts a warning nor ends one.
//! - [`plan_remove`] is the one place that decides whether a work copy is a
//!   candidate for removal, and [`RemoveCandidate::confirm`] the one place that
//!   decides whether a candidate may be removed now, under a hold that was
//!   written to the store. Only `confirm` makes a [`WholeRemoval`], and the port
//!   that removes takes nothing else. The root of a work copy is the copy
//!   itself (not a directory of copies); its owner, a job or a session, is
//!   read by the app as [`WorkOwner::holder_ask`] says and judged by
//!   [`HolderEnd::of`]. A doubt keeps the copy: a key, a place, a keep, a
//!   walk, a process, an owner or a volume that could not be told.
//! - Nothing here touches the file system, a process or the clock; the size, the
//!   time of the last write and which volumes are in use are read by an adapter
//!   and passed in, and a fact that could not be read is a value
//!   ([`Read::Failed`](crate::domain::worktree::Read::Failed)), never a zero.
//!
//! # Errors
//!
//! [`InvalidHolding`] says which field of a holding is wrong and why;
//! [`InvalidSizeCap`] and [`InvalidContainerVolume`] say what is wrong with a
//! cap and a volume name; [`InvalidLedger`] says which holdings or sweeps do not
//! fit together. Fix the entry that is named.

mod cap;
mod holder;
#[allow(clippy::module_inception)]
mod holding;
mod kind;
mod ledger;
mod place;
mod plan;
mod remove;
mod volume;
mod warn;

pub use cap::{InvalidSizeCap, ReclaimWhen, SizeCap};
pub use holder::{HolderAsk, HolderDoubt, HolderEnd, HolderSeen};
pub use holding::{
    BuildOutput, Cache, CapParts, ContainerStore, FactSet, Holding, HoldingParts, HoldingRoot,
    InvalidHolding, Log, Transcript, WhenParts, WorkCopy, WorkOwner,
};
pub use kind::{FactKind, HoldingKeyPath, HoldingKind, HoldingPart, ReclaimWhenPart, SizeCapPart};
pub use ledger::{InvalidLedger, Ledger, Reclaimable, ReclaimableKind, Removable, Warnable};
pub use place::{GuardedDir, OverlapWith, PlaceProblem, RootPlace};
pub use plan::{
    Action, Busy, KeepWhy, LastWritten, ReclaimDecision, ReclaimFacts, WarnDoubt, WarnFacts,
    WarnVerdict, plan_reclaim, plan_warn,
};
pub use remove::{
    RecheckFacts, RemoveCandidate, RemoveFacts, RemovePlan, StayWhy, WholeRemoval, plan_remove,
};
pub use volume::{ContainerVolume, InvalidContainerVolume, Volumes};
pub use warn::{WarnChange, Warnings};

#[cfg(test)]
pub(crate) use ledger::ledger_of;
