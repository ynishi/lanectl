//! What a reclaim of space, and a claim, say happened.
//!
//! ```text
//!   SpaceNeeded ─> Selected ─> (Removed | PartlyRemoved | RemoveFailed | Skipped)* ─> Freed
//!                           └> NeedUnmet           when the bands ran out first
//!   Claimed ─> Released                            a lane's run on a resource
//! ```
//!
//! # Invariants
//!
//! - Each event is made by the transition it reports: [`SpaceEvent::needed`],
//!   [`SpaceEvent::selected`] (and its `NeedUnmet`),
//!   [`Removal::record`](super::removal::Removal::record),
//!   [`SpaceEvent::freed`], [`Claim::begin`](super::marks::Claim::begin) and
//!   [`Claim::release`](super::marks::Claim::release).
//! - `Freed` is what the disk says before and after (statfs), not the sum of
//!   the sizes measured: other programs write meanwhile.

use super::ids::{ClaimId, RemovalId, SelectionId};
use super::kind::Kind;
use super::location::Location;
use super::need::Need;
use super::removal::{Skip, Trouble};
use super::selection::{Fill, Selection};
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
    /// What will be removed was chosen.
    Selected {
        /// The selection.
        selection: SelectionId,
        /// How many occupants it picked.
        picked: u32,
        /// The space they take.
        total: Bytes,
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
        /// The space it took when measured.
        expected: Bytes,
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
    /// The bands the pressure reaches ran out before the need was met.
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

    /// What `selection` chose: `Selected`, and `NeedUnmet` after it when the
    /// bands ran out first.
    pub fn selected(selection: &Selection) -> Vec<Self> {
        let picked = u32::try_from(selection.picked().len()).unwrap_or(u32::MAX);
        let mut events = vec![Self::Selected {
            selection: selection.id(),
            picked,
            total: selection.total(),
        }];
        if let Fill::Unmet { short } = selection.fill() {
            events.push(Self::NeedUnmet {
                selection: selection.id(),
                need: selection.need().amount(),
                short,
            });
        }
        events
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
