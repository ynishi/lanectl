//! What a cleaning leaves behind in the record: what it removed and what it
//! kept, with the reason.
//!
//! ```text
//!   Removed { recipe, place, dir, bytes }       one directory taken out (or, in a dry run, that would be)
//!   Kept                                        one thing left alone, and why
//!        Workspace(KeepReason)                  plan said no: mode, a keep, use, volume, a writer
//!        InUse(InUse)                           the queue refused the hold: a lease, a waiter, another hold
//!        OwnProcessUnreadable                   the cleaning could not name itself as the holder
//!        Directory { recipe, place, dir, why }  select said no: not plain, no marker, no tag, a boundary ..
//!        Failed { recipe, place, dir }          measuring or removing it failed
//! ```
//!
//! # Invariants
//!
//! - A directory that is not there is not a [`Kept`]: it is not a reason to
//!   say anything, so [`SkipReason::Absent`] is never a [`Kept::Directory`].
//!   [`Kept::of_skip`] is the one place that turns a skip into a kept thing.
//! - Every [`Kept`] is in the report of a run, but only the ones for which
//!   [`Kept::is_recorded`] is true are written to the daemon's record. That
//!   function is the one place that decides it; a use case filters by it and
//!   does not look at the reasons.
//! - A reason that is true of a workspace at every run for as long as the
//!   mode, the use, the keep, the volume or the shape of the workspace lasts is
//!   in the report and not in the record: a disk alert repeats its cleaning, and
//!   with many workspaces under the roots one event per workspace per run would
//!   say nothing new and grow without bound. Those are: the mode, a recent use,
//!   a keep (and one that could not be read), no clue to the use
//!   ([`KeepReason::NotTracked`]), another volume ([`KeepReason::OtherVolume`])
//!   and a directory that holds a boundary ([`SkipReason::HoldsBoundary`]).
//!   What is recorded is what a person may want to look into: a clue or a
//!   volume or a writer that could not be read, a hold that was refused, a
//!   directory that could not be removed or that is not what a rule may
//!   name.
//! - These are the values of a use case's report and of the daemon's record;
//!   they carry no path, only the workspace key, the recipe, the place (a
//!   path relative to the workspace, empty for the workspace itself) and the
//!   directory name. The one exception is a reason that names a keep
//!   ([`KeepReason::Declared`]): a keep from the settings is named by its path,
//!   and that is only ever in the report, because the record does not keep it
//!   ([`Kept::is_recorded`]).

use std::collections::BTreeSet;

use super::{ArtifactDir, KeepReason, PlaceDir, SkipReason};
use crate::domain::health::Bytes;
use crate::domain::ids::RecipeName;
use crate::domain::queue::InUse;

/// One directory that was removed, or in a dry run would be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    /// The recipe whose rule names the directory.
    pub recipe: RecipeName,
    /// The place of the workspace the directory is beside: the workspace
    /// itself, or a directory below it where the recipe's marker stands.
    pub place: PlaceDir,
    /// The directory.
    pub dir: ArtifactDir,
    /// What it held, as far as it could be measured.
    pub bytes: Bytes,
}

/// What was left alone, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    /// The plan left the workspace alone.
    Workspace(KeepReason),
    /// The queue would not hold the workspace.
    InUse(InUse),
    /// The process that would have held the workspace could not be read.
    OwnProcessUnreadable,
    /// A directory of the workspace was not selected.
    Directory {
        /// The recipe whose rule names it.
        recipe: RecipeName,
        /// The place it is beside.
        place: PlaceDir,
        /// The directory.
        dir: ArtifactDir,
        /// Why it was not selected.
        why: SkipReason,
    },
    /// A directory that was selected could not be measured or removed.
    Failed {
        /// The recipe whose rule names it.
        recipe: RecipeName,
        /// The place it is beside.
        place: PlaceDir,
        /// The directory.
        dir: ArtifactDir,
    },
}

impl Kept {
    /// The directory a skip left alone, or `None` when the directory was not
    /// there and there is nothing to say.
    pub fn of_skip(
        recipe: RecipeName,
        place: PlaceDir,
        dir: ArtifactDir,
        why: SkipReason,
    ) -> Option<Self> {
        match why {
            SkipReason::Absent => None,
            SkipReason::Unreadable
            | SkipReason::Redirected
            | SkipReason::Elsewhere
            | SkipReason::MarkerMissing
            | SkipReason::TagMissing
            | SkipReason::HoldsBoundary => Some(Self::Directory {
                recipe,
                place,
                dir,
                why,
            }),
        }
    }

    /// Whether this is a directory that a skip left alone and that is one of
    /// `dirs` (each a place and a directory): a directory that one recipe's
    /// rule removed is not also kept because another recipe's rule skipped
    /// it.
    pub fn is_skip_of_any(&self, dirs: &BTreeSet<(PlaceDir, ArtifactDir)>) -> bool {
        match self {
            Self::Directory { place, dir, .. } => dirs.contains(&(place.clone(), dir.clone())),
            Self::Workspace(_)
            | Self::InUse(_)
            | Self::OwnProcessUnreadable
            | Self::Failed { .. } => false,
        }
    }

    /// Whether the daemon's record keeps this, as an
    /// [`ArtifactKept`](crate::domain::watch::WatchEvent::ArtifactKept) event.
    /// This is the one place that decides it; the module doc says which are
    /// not and why.
    pub fn is_recorded(&self) -> bool {
        match self {
            Self::Workspace(
                KeepReason::ModeOff
                | KeepReason::RecentlyUsed
                | KeepReason::Declared(_)
                | KeepReason::KeepUnknown(_)
                | KeepReason::NotTracked
                | KeepReason::OtherVolume,
            )
            | Self::Directory {
                why: SkipReason::HoldsBoundary,
                ..
            } => false,
            Self::Workspace(
                KeepReason::ActivityUnknown
                | KeepReason::VolumeUnknown
                | KeepReason::Busy
                | KeepReason::BusyUnknown,
            )
            | Self::InUse(_)
            | Self::OwnProcessUnreadable
            | Self::Directory { .. }
            | Self::Failed { .. } => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::recipe_name;

    fn target() -> ArtifactDir {
        ArtifactDir::new("target").unwrap()
    }

    fn nested() -> PlaceDir {
        PlaceDir::new("crates/a").unwrap()
    }

    #[test]
    fn a_directory_that_is_not_there_is_not_something_kept() {
        let dir = target();
        assert_eq!(
            Kept::of_skip(
                recipe_name("cargo"),
                PlaceDir::root(),
                dir.clone(),
                SkipReason::Absent
            ),
            None
        );
        for why in [
            SkipReason::Unreadable,
            SkipReason::Redirected,
            SkipReason::Elsewhere,
            SkipReason::MarkerMissing,
            SkipReason::TagMissing,
            SkipReason::HoldsBoundary,
        ] {
            assert_eq!(
                Kept::of_skip(recipe_name("cargo"), nested(), dir.clone(), why),
                Some(Kept::Directory {
                    recipe: recipe_name("cargo"),
                    place: nested(),
                    dir: dir.clone(),
                    why
                })
            );
        }
    }

    #[test]
    fn only_a_skipped_directory_of_the_same_place_among_the_given_ones_is_a_skip_of_any() {
        let other = ArtifactDir::new("build").unwrap();
        let dirs: BTreeSet<_> = [(PlaceDir::root(), target())].into();
        let skipped = |place: PlaceDir, dir: &ArtifactDir| Kept::Directory {
            recipe: recipe_name("cargo"),
            place,
            dir: dir.clone(),
            why: SkipReason::Redirected,
        };
        assert!(skipped(PlaceDir::root(), &target()).is_skip_of_any(&dirs));
        assert!(!skipped(PlaceDir::root(), &other).is_skip_of_any(&dirs));
        assert!(
            !skipped(nested(), &target()).is_skip_of_any(&dirs),
            "the target of another place is another directory"
        );
        let failed = Kept::Failed {
            recipe: recipe_name("cargo"),
            place: PlaceDir::root(),
            dir: target(),
        };
        assert!(!failed.is_skip_of_any(&dirs));
        assert!(!Kept::Workspace(KeepReason::Busy).is_skip_of_any(&dirs));
        assert!(!Kept::InUse(InUse::Leased).is_skip_of_any(&dirs));
        assert!(!Kept::OwnProcessUnreadable.is_skip_of_any(&dirs));
    }

    #[test]
    fn what_is_true_of_a_workspace_at_every_run_is_reported_and_not_recorded() {
        use super::super::{KeepPath, KeepRef};
        let line = KeepRef::Settings(KeepPath::new("/work/a").unwrap());
        let declared = KeepRef::Declared(crate::domain::ids::KeepId::new(uuid::Uuid::from_u128(1)));
        let unreadable = KeepRef::Settings(KeepPath::new("/work/u").unwrap());
        let held_by_a_boundary = Kept::Directory {
            recipe: recipe_name("cargo"),
            place: PlaceDir::root(),
            dir: target(),
            why: SkipReason::HoldsBoundary,
        };
        let not_recorded = [
            Kept::Workspace(KeepReason::ModeOff),
            Kept::Workspace(KeepReason::RecentlyUsed),
            Kept::Workspace(KeepReason::Declared(line)),
            Kept::Workspace(KeepReason::Declared(declared)),
            Kept::Workspace(KeepReason::KeepUnknown(unreadable)),
            Kept::Workspace(KeepReason::NotTracked),
            Kept::Workspace(KeepReason::OtherVolume),
            held_by_a_boundary,
        ];
        for kept in &not_recorded {
            assert!(!kept.is_recorded(), "{kept:?}");
        }
        let recorded = [
            Kept::Workspace(KeepReason::ActivityUnknown),
            Kept::Workspace(KeepReason::VolumeUnknown),
            Kept::Workspace(KeepReason::Busy),
            Kept::Workspace(KeepReason::BusyUnknown),
            Kept::InUse(InUse::Leased),
            Kept::OwnProcessUnreadable,
            Kept::Directory {
                recipe: recipe_name("cargo"),
                place: PlaceDir::root(),
                dir: target(),
                why: SkipReason::Redirected,
            },
            Kept::Failed {
                recipe: recipe_name("cargo"),
                place: PlaceDir::root(),
                dir: target(),
            },
        ];
        for kept in &recorded {
            assert!(kept.is_recorded(), "{kept:?}");
        }
    }
}
