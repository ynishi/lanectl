//! The removal of one picked occupant, and what came of it.
//!
//! ```text
//!   RemovalOutcome  Removed | Absent | PartlyRemoved(trouble) | Failed(trouble)     what the adapter says
//!   Removal::record(id, selection, candidate, outcome) ──> (Removal, SpaceEvent)
//!        Removed, Absent ──> SpaceEvent::Removed
//!        PartlyRemoved   ──> SpaceEvent::PartlyRemoved
//!        Failed          ──> SpaceEvent::RemoveFailed
//!   Skip                 ClaimNotHeld | Cancelled | NoLongerRecoverable(why)
//!                                                         a picked occupant that was not touched
//! ```
//!
//! # Invariants
//!
//! - A removal is of a [`Candidate`], so of a deletable occupant only.
//! - Every removal gives one event, and [`Removal::record`] is the one place
//!   that turns an outcome into it.
//! - A picked occupant a claim is on is removed only while the run that made
//!   the claim is held; one whose run could not be held is skipped
//!   ([`Skip::ClaimNotHeld`]), not removed.
//! - Git work is judged again right before it is removed: work that became
//!   irreplaceable since the survey (a new change, a commit, a stash) is
//!   skipped ([`Skip::NoLongerRecoverable`]), not removed.

use super::band::Band;
use super::event::SpaceEvent;
use super::ids::{ClaimId, RemovalId, SelectionId};
use super::kind::Kind;
use super::location::Location;
use super::occupant::Irreplaceable;
use super::selection::Candidate;
use crate::domain::health::Bytes;

/// What went wrong with a removal, as the adapter read the file system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum Trouble {
    /// Permission was denied.
    PermissionDenied,
    /// Something is in use.
    Busy,
    /// The tree is deeper than a removal goes.
    TooDeep,
    /// The process ran out of descriptors.
    NoDescriptors,
    /// A directory was written into while it was emptied.
    NotEmptied,
    /// A mount below it was left, and the directories that hold it.
    KeptMount,
    /// A link stands on the way, or is the occupant itself.
    Link,
    /// It is on another volume than the directory it lies in.
    OtherVolume,
    /// The directory it lies in is not where it was, or not a directory.
    Moved,
    /// The directory it lies in is too near the root of the file system.
    TooShallow,
    /// Something on the way could not be looked at.
    Unreadable,
    /// Anything else the file system said.
    Other,
}

impl Trouble {
    /// The name, as the output writes it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::PermissionDenied => "permission_denied",
            Self::Busy => "busy",
            Self::TooDeep => "too_deep",
            Self::NoDescriptors => "no_descriptors",
            Self::NotEmptied => "not_emptied",
            Self::KeptMount => "kept_mount",
            Self::Link => "link",
            Self::OtherVolume => "other_volume",
            Self::Moved => "moved",
            Self::TooShallow => "too_shallow",
            Self::Unreadable => "unreadable",
            Self::Other => "other",
        }
    }
}

/// What the removal of one occupant came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum RemovalOutcome {
    /// It is gone.
    Removed,
    /// It was not there any more.
    Absent,
    /// Some of it is gone, and why the rest is not.
    PartlyRemoved(Trouble),
    /// None of it, or an unknown part, is gone, and why.
    Failed(Trouble),
}

/// Why a picked occupant was not touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Skip {
    /// The run that claims it could not be held.
    ClaimNotHeld(ClaimId),
    /// The reclaim was cancelled before it came to it.
    Cancelled,
    /// Judged again right before its removal, it could no longer be had
    /// again, for this reason.
    NoLongerRecoverable(Irreplaceable),
}

/// The removal of one occupant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    id: RemovalId,
    selection: SelectionId,
    location: Location,
    kind: Kind,
    band: Band,
    expected: Bytes,
    outcome: RemovalOutcome,
}

impl Removal {
    /// The removal of `candidate`, picked by `selection`, that came to
    /// `outcome`, and its event: the one place an outcome becomes an event.
    pub fn record(
        id: RemovalId,
        selection: SelectionId,
        candidate: &Candidate,
        outcome: RemovalOutcome,
    ) -> (Self, SpaceEvent) {
        let removal = Self {
            id,
            selection,
            location: candidate.location().clone(),
            kind: candidate.occupant().kind(),
            band: candidate.band(),
            expected: candidate.size(),
            outcome,
        };
        let location = removal.location.clone();
        let event = match outcome {
            RemovalOutcome::Removed | RemovalOutcome::Absent => SpaceEvent::Removed {
                selection,
                removal: id,
                location,
                kind: removal.kind,
                expected: removal.expected,
            },
            RemovalOutcome::PartlyRemoved(trouble) => SpaceEvent::PartlyRemoved {
                selection,
                removal: id,
                location,
                trouble,
            },
            RemovalOutcome::Failed(trouble) => SpaceEvent::RemoveFailed {
                selection,
                removal: id,
                location,
                trouble,
            },
        };
        (removal, event)
    }

    /// Its id.
    pub const fn id(&self) -> RemovalId {
        self.id
    }

    /// The selection that picked it.
    pub const fn selection(&self) -> SelectionId {
        self.selection
    }

    /// Where it was.
    pub const fn location(&self) -> &Location {
        &self.location
    }

    /// What it was.
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// Its band when it was picked.
    pub const fn band(&self) -> Band {
        self.band
    }

    /// The space it took when it was measured.
    pub const fn expected(&self) -> Bytes {
        self.expected
    }

    /// What came of it.
    pub const fn outcome(&self) -> RemovalOutcome {
        self.outcome
    }
}
