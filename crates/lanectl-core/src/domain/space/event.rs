//! What a reclaim of space, and a claim, say happened.
//!
//! ```text
//!   SpaceNeeded ─> (Selected ─> (Removed | PartlyRemoved | RemoveFailed | Skipped)*)+ ─> Freed
//!                                                          [─> NeedUnmet   less free than wanted at the end]
//!   Claimed ─> Released                            a lane's run on a resource
//! ```
//!
//! # Invariants
//!
//! - Each event is made by the transition it reports: [`SpaceEvent::needed`],
//!   [`SpaceEvent::selected`],
//!   [`Removal::record`](super::removal::Removal::record),
//!   [`SpaceEvent::freed`], [`SpaceEvent::unmet`],
//!   [`Claim::begin`](super::marks::Claim::begin) and
//!   [`Claim::release`](super::marks::Claim::release).
//! - `Freed`, the `freed` of a removal and `NeedUnmet` are what the disk says
//!   (statfs), never a size measured: nothing is measured, and other programs
//!   write meanwhile.

use super::ids::{ClaimId, RemovalId, SelectionId};
use super::kind::Kind;
use super::location::Location;
use super::need::Need;
use super::removal::{Skip, Trouble};
use super::selection::Selection;
use crate::domain::health::Bytes;
use crate::domain::ids::{OwnerName, WorkspaceKey};
use crate::domain::time::Timestamp;

/// One thing that happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpaceEvent {
    /// Space is wanted.
    SpaceNeeded {
        /// How much, and under which pressure.
        need: Need,
    },
    /// The order of removal was made.
    Selected {
        /// The selection.
        selection: SelectionId,
        /// How many occupants are in the order: the reclaim may stop before
        /// the last.
        reached: u32,
    },
    /// One occupant is gone (or was already gone).
    Removed {
        /// The selection that picked it.
        selection: SelectionId,
        /// The removal.
        removal: RemovalId,
        /// Where it was.
        location: Location,
        /// What it was.
        kind: Kind,
        /// What the disk says the removal freed; none when the free space
        /// could not be read before and after it.
        freed: Option<Bytes>,
    },
    /// Part of one occupant is gone.
    PartlyRemoved {
        /// The selection that picked it.
        selection: SelectionId,
        /// The removal.
        removal: RemovalId,
        /// Where it is.
        location: Location,
        /// Why the rest is not.
        trouble: Trouble,
    },
    /// One occupant could not be removed.
    RemoveFailed {
        /// The selection that picked it.
        selection: SelectionId,
        /// The removal.
        removal: RemovalId,
        /// Where it is.
        location: Location,
        /// Why.
        trouble: Trouble,
    },
    /// One picked occupant was not touched.
    Skipped {
        /// The selection that picked it.
        selection: SelectionId,
        /// Where it is.
        location: Location,
        /// Why.
        why: Skip,
    },
    /// What the disk says was freed.
    Freed {
        /// Free before.
        before: Bytes,
        /// Free after.
        after: Bytes,
        /// The difference, zero when there is less free after.
        freed: Bytes,
    },
    /// A lane's run claims a resource.
    Claimed {
        /// The claim.
        claim: ClaimId,
        /// Who.
        owner: OwnerName,
        /// The workspace of the run.
        run: WorkspaceKey,
        /// When.
        at: Timestamp,
    },
    /// A claim ended.
    Released {
        /// The claim.
        claim: ClaimId,
        /// When.
        at: Timestamp,
    },
    /// The reclaim ended with less free than its need wanted: the bands the
    /// pressure reaches ran out, or what was in them could not all be removed.
    NeedUnmet {
        /// The selection.
        selection: SelectionId,
        /// How much was needed.
        need: Bytes,
        /// How much is still short.
        short: Bytes,
    },
}

impl SpaceEvent {
    /// That `need` is wanted.
    pub const fn needed(need: Need) -> Self {
        Self::SpaceNeeded { need }
    }

    /// That `selection` made its order.
    pub fn selected(selection: &Selection) -> Self {
        Self::Selected {
            selection: selection.id(),
            reached: u32::try_from(selection.order().len()).unwrap_or(u32::MAX),
        }
    }

    /// `NeedUnmet` when `free_after` is free at the end of the reclaim of
    /// `selection` and that is short of `need`; none when it is not.
    pub fn unmet(selection: SelectionId, need: &Need, free_after: Bytes) -> Option<Self> {
        need.short_after(free_after).map(|short| Self::NeedUnmet {
            selection,
            need: need.amount(),
            short,
        })
    }

    /// What the disk freed, from its free space `before` and `after`.
    pub const fn freed(before: Bytes, after: Bytes) -> Self {
        Self::Freed {
            before,
            after,
            freed: Bytes::new(after.get().saturating_sub(before.get())),
        }
    }
}
