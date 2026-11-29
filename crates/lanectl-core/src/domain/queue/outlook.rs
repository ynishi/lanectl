//! Where a waiting job stands in the line, and whether waiting can change it.
//!
//! [`Queue::place`](super::Queue) says why a job has no slot ([`WaitReason`]);
//! this module names what a caller keeps of that answer ([`LinePosition`]) and
//! says whether the answer can ever change by waiting ([`WaitOutlook`]).
//!
//! ```text
//!   Placement::Waiting { ahead, reason } ──> LinePosition { ahead, reason }
//!
//!   reason.outlook()   NoFreeSlot | BehindOthers | WorkspaceBeingCleaned ──> MayEnd
//!                      NoCapableLane | LaneOff                           ──> Never
//! ```
//!
//! # Invariants
//!
//! - [`WaitReason::outlook`] is the only code that says whether a wait can
//!   end. Its `match` names every variant, so a new reason does not compile
//!   until its outlook is decided here.
//! - A position carries the pair that `place` gave and nothing else; it is
//!   never worked out again from the queue.
//! - [`WaitKind`] names a reason without its details (the holders), so two
//!   positions of one kind differ only in what the kind carries.

use super::place::{Placement, WaitReason};

/// How many jobs are ahead of a waiting job, and why it has no slot: what a
/// caller keeps of one placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinePosition {
    /// How many jobs it competes with are ahead of it.
    pub ahead: usize,
    /// Why it has no slot.
    pub reason: WaitReason,
}

impl LinePosition {
    /// The position of a job that waits behind `ahead` others for `reason`.
    pub fn new(ahead: usize, reason: WaitReason) -> Self {
        Self { ahead, reason }
    }

    /// The position a placement gives, or `None` when the job has a slot.
    pub fn of(placement: Placement) -> Option<Self> {
        match placement {
            Placement::Open { .. } => None,
            Placement::Waiting { ahead, reason } => Some(Self { ahead, reason }),
        }
    }

    /// Whether waiting can change this position.
    pub fn outlook(&self) -> WaitOutlook {
        self.reason.outlook()
    }
}

/// Whether a wait for a slot can end by waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutlook {
    /// A slot can come free, or the hold can end, so waiting can end.
    MayEnd,
    /// Nothing that a waiting job sees changes the answer: the settings of this
    /// process decide it, and they are read once at its start.
    Never,
}

/// The kind of a [`WaitReason`], without what the kind carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitKind {
    /// [`WaitReason::NoFreeSlot`].
    NoFreeSlot,
    /// [`WaitReason::BehindOthers`].
    BehindOthers,
    /// [`WaitReason::NoCapableLane`].
    NoCapableLane,
    /// [`WaitReason::LaneOff`].
    LaneOff,
    /// [`WaitReason::WorkspaceBeingCleaned`].
    WorkspaceBeingCleaned,
}

impl WaitKind {
    /// Every kind with its name, the one table the names are read from: the
    /// record keeps a kind under it and the output writes it.
    pub const NAMES: &'static [(Self, &'static str)] = &[
        (Self::NoFreeSlot, "no_free_slot"),
        (Self::BehindOthers, "behind_others"),
        (Self::NoCapableLane, "no_capable_lane"),
        (Self::LaneOff, "lane_off"),
        (Self::WorkspaceBeingCleaned, "workspace_being_cleaned"),
    ];

    /// The name of this kind.
    pub fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|(kind, _)| *kind == self)
            .map_or("", |(_, name)| name)
    }
}

impl WaitReason {
    /// Whether waiting can end this wait. The same answer for a call that
    /// waits and for one that does not.
    pub fn outlook(&self) -> WaitOutlook {
        match self {
            Self::NoFreeSlot { .. } | Self::BehindOthers | Self::WorkspaceBeingCleaned => {
                WaitOutlook::MayEnd
            }
            Self::NoCapableLane | Self::LaneOff => WaitOutlook::Never,
        }
    }

    /// The kind of this reason.
    pub fn kind(&self) -> WaitKind {
        match self {
            Self::NoFreeSlot { .. } => WaitKind::NoFreeSlot,
            Self::BehindOthers => WaitKind::BehindOthers,
            Self::NoCapableLane => WaitKind::NoCapableLane,
            Self::LaneOff => WaitKind::LaneOff,
            Self::WorkspaceBeingCleaned => WaitKind::WorkspaceBeingCleaned,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ids::{LaneName, OwnerName};

    fn holders(names: &[&str]) -> WaitReason {
        WaitReason::NoFreeSlot {
            holders: names.iter().map(|n| OwnerName::new(*n).unwrap()).collect(),
        }
    }

    #[test]
    fn a_wait_for_a_slot_or_a_hold_may_end() {
        assert_eq!(holders(&["a"]).outlook(), WaitOutlook::MayEnd);
        assert_eq!(WaitReason::BehindOthers.outlook(), WaitOutlook::MayEnd);
        assert_eq!(
            WaitReason::WorkspaceBeingCleaned.outlook(),
            WaitOutlook::MayEnd
        );
    }

    #[test]
    fn a_class_no_lane_runs_or_every_lane_off_never_ends() {
        assert_eq!(WaitReason::NoCapableLane.outlook(), WaitOutlook::Never);
        assert_eq!(WaitReason::LaneOff.outlook(), WaitOutlook::Never);
    }

    #[test]
    fn a_position_comes_from_a_waiting_placement_only() {
        let waiting = Placement::Waiting {
            ahead: 2,
            reason: WaitReason::BehindOthers,
        };
        assert_eq!(
            LinePosition::of(waiting),
            Some(LinePosition::new(2, WaitReason::BehindOthers))
        );
        let open = Placement::Open {
            lane: LaneName::new("local").unwrap(),
        };
        assert_eq!(LinePosition::of(open), None);
    }

    #[test]
    fn every_kind_has_one_name_and_the_names_differ() {
        for (kind, name) in WaitKind::NAMES {
            assert_eq!(kind.name(), *name);
        }
        let mut names: Vec<_> = WaitKind::NAMES.iter().map(|(_, name)| *name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), WaitKind::NAMES.len());
        assert_eq!(WaitKind::NAMES.len(), 5);
    }

    #[test]
    fn the_kind_ignores_the_holders() {
        assert_eq!(holders(&["a"]).kind(), holders(&["b", "c"]).kind());
        assert_ne!(holders(&["a"]).kind(), WaitReason::BehindOthers.kind());
    }

    #[test]
    fn a_position_has_the_outlook_of_its_reason() {
        assert_eq!(
            LinePosition::new(0, WaitReason::LaneOff).outlook(),
            WaitOutlook::Never
        );
    }
}
