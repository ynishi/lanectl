//! What holds space on the disk, whether it is regenerable as it lies, and
//! the one door from an occupant to what may be removed.
//!
//! ```text
//!   Recoverable::as_found(kind, holds_denied, holds_work_tree)      what the walk can tell
//!        holds a denied place                           ──> Irreplaceable(HoldsDenied)
//!        a `.git` directly inside, not a cache          ──> Irreplaceable(HoldsWorkTree)
//!        otherwise                                      ──> Regenerable
//!
//!   right before a removal:
//!   Recoverable::of_work_tree(kind, work tree below)    the look below it, a few levels deep
//!        a work tree there, not a cache                 ──> Irreplaceable(HoldsWorkTree)
//!        it could not be read, not a cache              ──> Irreplaceable(WorkTreeUnread)
//!   Recoverable::of_tracked(tracked)
//!        git tracks no file in it (or no repository has it) ──> Regenerable
//!        git tracks files in it                         ──> Irreplaceable(Tracked { files })
//!        it could not be read                           ──> Irreplaceable(TrackedUnread)
//!
//!   Occupant::classify ──> Classified::Deletable(Deletable)       the only way a Deletable is made
//!                      ──> Classified::Guarded(Guarded)           never selected, at any pressure
//! ```
//!
//! # Invariants
//!
//! - An occupant is a regenerable resource of a [`Kind`]; nothing else is
//!   ever one, so a work tree, a clone or a source file never reaches a
//!   selection.
//! - An occupant carries no size: what a removal freed is what the disk says
//!   (statfs) before and after it, so nothing is measured to choose.
//! - A resource directory that git tracks files in (a committed `dist/`, a
//!   vendored directory) is not regenerable: git has those files as source.
//!   Whether git tracks files in it is asked right before its removal, and
//!   one that it does is skipped, never removed.
//! - What could not be read is a doubt, and a doubt keeps:
//!   [`Irreplaceable::TrackedUnread`], [`Irreplaceable::WorkTreeUnread`].
//! - An occupant that holds a place a Deny rule or the operating system
//!   closes is irreplaceable as a whole: removing it would remove that place.
//!   So is build output or dependencies that hold a git work tree (an
//!   editable checkout in a `.venv`, a clone put inside a `target`): removing
//!   it would remove that work tree. A cache may hold git checkouts of its
//!   own (`~/.cargo/git`): the tool fetches them again
//!   ([`Recoverable::work_tree_counts`]).
//! - An irreplaceable occupant never becomes a [`Deletable`]: the type has no
//!   public constructor, and [`Occupant::classify`] makes one only of a
//!   regenerable occupant. A selection and a removal take `Deletable` values
//!   only.

use super::kind::{Family, Kind};
use super::location::Location;
use crate::domain::time::Timestamp;
use crate::domain::worktree::Read;

/// Why an occupant is never taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Irreplaceable {
    /// git tracks files in it: it is source, not output.
    Tracked {
        /// How many files.
        files: u32,
    },
    /// Whether git tracks files in it could not be read.
    TrackedUnread,
    /// It holds a place that is denied.
    HoldsDenied,
    /// It holds a git work tree (a clone or a worktree), and it is no cache.
    HoldsWorkTree,
    /// Whether it holds a git work tree could not be read, and it is no
    /// cache.
    WorkTreeUnread,
}

/// Whether losing an occupant can be undone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Recoverable {
    /// A build, a package manager or a tool writes it again.
    Regenerable,
    /// It cannot, for this reason.
    Irreplaceable(Irreplaceable),
}

impl Recoverable {
    /// Whether a git work tree inside a resource of `kind` keeps it: build
    /// output and dependencies yes, a cache no (it fetches its checkouts
    /// again). The one place that says it.
    pub const fn work_tree_counts(kind: Kind) -> bool {
        matches!(kind.family(), Family::BuildOutput | Family::Dependencies)
    }

    /// Whether a resource of `kind` is regenerable as far as the walk can
    /// tell: `holds_denied` is whether a closed place may lie inside it,
    /// `holds_work_tree` whether an entry `.git` lies directly in it. git is
    /// asked, and a work tree deeper inside looked for, right before a removal
    /// ([`Recoverable::of_work_tree`], [`Recoverable::of_tracked`]).
    pub const fn as_found(kind: Kind, holds_denied: bool, holds_work_tree: bool) -> Self {
        if holds_denied {
            return Self::Irreplaceable(Irreplaceable::HoldsDenied);
        }
        if holds_work_tree && Self::work_tree_counts(kind) {
            return Self::Irreplaceable(Irreplaceable::HoldsWorkTree);
        }
        Self::Regenerable
    }

    /// Whether a resource of `kind` is regenerable, by the look for a git
    /// work tree below it made right before its removal: `Got(true)` when one
    /// was seen.
    pub const fn of_work_tree(kind: Kind, work_tree: Read<bool>) -> Self {
        if !Self::work_tree_counts(kind) {
            return Self::Regenerable;
        }
        match work_tree {
            Read::Got(false) => Self::Regenerable,
            Read::Got(true) => Self::Irreplaceable(Irreplaceable::HoldsWorkTree),
            Read::Failed => Self::Irreplaceable(Irreplaceable::WorkTreeUnread),
        }
    }

    /// Whether a resource that git tracks `tracked` files in is regenerable:
    /// asked right before a removal.
    pub const fn of_tracked(tracked: Read<u32>) -> Self {
        match tracked {
            Read::Got(0) => Self::Regenerable,
            Read::Got(files) => Self::Irreplaceable(Irreplaceable::Tracked { files }),
            Read::Failed => Self::Irreplaceable(Irreplaceable::TrackedUnread),
        }
    }
}

/// A resource that holds space: where, what, when it was last touched, and
/// whether losing it can be undone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occupant {
    location: Location,
    kind: Kind,
    touched: Timestamp,
    recoverable: Recoverable,
}

impl Occupant {
    /// An occupant as the walk found it.
    pub const fn new(
        location: Location,
        kind: Kind,
        touched: Timestamp,
        recoverable: Recoverable,
    ) -> Self {
        Self {
            location,
            kind,
            touched,
            recoverable,
        }
    }

    /// Where it is.
    pub const fn location(&self) -> &Location {
        &self.location
    }

    /// What it is.
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// When it was last written, as the walk read it.
    pub const fn touched(&self) -> Timestamp {
        self.touched
    }

    /// Whether losing it can be undone.
    pub const fn recoverable(&self) -> Recoverable {
        self.recoverable
    }

    /// Deletable or guarded: the one door to a [`Deletable`].
    pub fn classify(self) -> Classified {
        match self.recoverable {
            Recoverable::Irreplaceable(why) => Classified::Guarded(Guarded {
                occupant: self,
                why,
            }),
            Recoverable::Regenerable => Classified::Deletable(Deletable(self)),
        }
    }
}

/// A regenerable occupant. Made by [`Occupant::classify`] only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deletable(Occupant);

impl Deletable {
    /// The occupant.
    pub const fn occupant(&self) -> &Occupant {
        &self.0
    }

    /// Where it is.
    pub const fn location(&self) -> &Location {
        self.0.location()
    }

    /// What it is.
    pub const fn kind(&self) -> Kind {
        self.0.kind()
    }

    /// When it was last written.
    pub const fn touched(&self) -> Timestamp {
        self.0.touched()
    }
}

/// An occupant that is never taken, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guarded {
    occupant: Occupant,
    why: Irreplaceable,
}

impl Guarded {
    /// The occupant.
    pub const fn occupant(&self) -> &Occupant {
        &self.occupant
    }

    /// Why it is never taken.
    pub const fn why(&self) -> Irreplaceable {
        self.why
    }
}

/// An occupant, sorted by whether it may ever be taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Classified {
    /// It may.
    Deletable(Deletable),
    /// It may not.
    Guarded(Guarded),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn occupant(recoverable: Recoverable) -> Occupant {
        Occupant::new(
            Location::new("/w/p/target").unwrap(),
            Kind::CargoTarget,
            Timestamp::from_micros(0),
            recoverable,
        )
    }

    #[test]
    fn a_resource_git_tracks_nothing_in_regenerates() {
        assert_eq!(
            Recoverable::of_tracked(Read::Got(0)),
            Recoverable::Regenerable
        );
        assert_eq!(
            Recoverable::as_found(Kind::CargoTarget, false, false),
            Recoverable::Regenerable
        );
    }

    #[test]
    fn a_resource_with_tracked_files_is_source_and_a_doubt_keeps_it() {
        assert_eq!(
            Recoverable::of_tracked(Read::Got(3)),
            Recoverable::Irreplaceable(Irreplaceable::Tracked { files: 3 })
        );
        assert_eq!(
            Recoverable::of_tracked(Read::Failed),
            Recoverable::Irreplaceable(Irreplaceable::TrackedUnread)
        );
    }

    #[test]
    fn holding_a_denied_place_is_irreplaceable_whatever_the_kind() {
        assert_eq!(
            Recoverable::as_found(Kind::Cache, true, false),
            Recoverable::Irreplaceable(Irreplaceable::HoldsDenied)
        );
    }

    #[test]
    fn a_work_tree_inside_output_or_dependencies_keeps_them_but_not_a_cache() {
        assert_eq!(
            Recoverable::as_found(Kind::PythonVenv, false, true),
            Recoverable::Irreplaceable(Irreplaceable::HoldsWorkTree)
        );
        assert_eq!(
            Recoverable::of_work_tree(Kind::CargoTarget, Read::Got(true)),
            Recoverable::Irreplaceable(Irreplaceable::HoldsWorkTree)
        );
        assert_eq!(
            Recoverable::of_work_tree(Kind::NodeModules, Read::Failed),
            Recoverable::Irreplaceable(Irreplaceable::WorkTreeUnread)
        );
        assert_eq!(
            Recoverable::of_work_tree(Kind::CargoTarget, Read::Got(false)),
            Recoverable::Regenerable
        );
        assert_eq!(
            Recoverable::as_found(Kind::Cache, false, true),
            Recoverable::Regenerable
        );
        assert_eq!(
            Recoverable::of_work_tree(Kind::Cache, Read::Failed),
            Recoverable::Regenerable
        );
        assert!(!Recoverable::work_tree_counts(Kind::Cache));
    }

    #[test]
    fn only_a_regenerable_occupant_is_deletable() {
        assert!(matches!(
            occupant(Recoverable::Regenerable).classify(),
            Classified::Deletable(_)
        ));
        match occupant(Recoverable::Irreplaceable(Irreplaceable::Tracked {
            files: 2,
        }))
        .classify()
        {
            Classified::Guarded(guarded) => {
                assert_eq!(guarded.why(), Irreplaceable::Tracked { files: 2 });
            }
            Classified::Deletable(_) => panic!("a tracked resource became deletable"),
        }
    }
}
