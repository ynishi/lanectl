//! What holds space on the disk, whether losing it can be undone, and the one
//! door from an occupant to what may be removed.
//!
//! ```text
//!   Recoverable::of(kind, allowance, holds_denied, git)
//!        holds a denied place                     ──> Irreplaceable(HoldsDenied)
//!        Kind::origin Regenerable                 ──> Regenerable
//!        Kind::origin GitWork, GitState::judge    ──> Restorable | Irreplaceable(Uncommitted | Unpushed | Stashed
//!                                                                              | IgnoredLocal | Unread(fact))
//!        Kind::origin Unknown, Allowance Explicit ──> Released    (the user named it)
//!        Kind::origin Unknown, Allowance Within   ──> Irreplaceable(UnknownOrigin)
//!
//!   Occupant::classify ──> Classified::Deletable(Deletable)       the only way a Deletable is made
//!                      ──> Classified::Guarded(Guarded)           never selected, at any pressure
//! ```
//!
//! # Invariants
//!
//! - An irreplaceable occupant never becomes a [`Deletable`]: the type has no
//!   public constructor, and [`Occupant::classify`] makes one only of an
//!   occupant whose loss can be undone. A selection and a removal take
//!   `Deletable` values only.
//! - Whatever could not be read about git work is a doubt, and a doubt keeps:
//!   [`Irreplaceable::Unread`].
//! - A git work tree that has ignored files that no build writes again (a
//!   `.env`, a local database) is irreplaceable: git does not have them.
//! - An occupant that holds a place a Deny rule or the operating system
//!   closes is irreplaceable as a whole: removing it would remove that place.
//!   So is one that holds another irreplaceable occupant
//!   ([`Irreplaceable::HoldsIrreplaceable`], given by the assessment).

use super::kind::{Kind, Origin};
use super::location::Location;
use super::scope::Allowance;
use crate::domain::health::Bytes;
use crate::domain::time::Timestamp;
use crate::domain::worktree::{Changes, Read};

/// The fact about git work that was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GitFact {
    /// Whether anything is uncommitted or untracked.
    Changes,
    /// Which commits are on no remote.
    Unpushed,
    /// Whether a stash is kept.
    Stash,
    /// Which ignored files are there.
    Ignored,
}

/// The ignored entries of a work tree, as the adapter recognized them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct IgnoredEntries {
    /// Entries a build or the system writes again (a `target`, a
    /// `node_modules`).
    pub regenerable: u32,
    /// Entries nothing writes again: local files git does not have.
    pub local: u32,
}

/// What the adapter read of a git work tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitState {
    /// Whether anything is uncommitted or untracked.
    pub changes: Read<Changes>,
    /// How many commits of its branches are on no remote.
    pub unpushed: Read<u32>,
    /// Whether a stash is kept.
    pub stash: Read<bool>,
    /// The ignored entries.
    pub ignored: Read<IgnoredEntries>,
}

impl GitState {
    /// Whether the work can be had again from elsewhere: the one place that
    /// judges git work.
    pub fn judge(&self) -> Recoverable {
        let irreplaceable = Recoverable::Irreplaceable;
        match self.changes {
            Read::Failed => return irreplaceable(Irreplaceable::Unread(GitFact::Changes)),
            Read::Got(Changes::Dirty) => return irreplaceable(Irreplaceable::Uncommitted),
            Read::Got(Changes::Clean) => {}
        }
        match self.unpushed {
            Read::Failed => return irreplaceable(Irreplaceable::Unread(GitFact::Unpushed)),
            Read::Got(commits) if commits > 0 => {
                return irreplaceable(Irreplaceable::Unpushed { commits });
            }
            Read::Got(_) => {}
        }
        match self.stash {
            Read::Failed => return irreplaceable(Irreplaceable::Unread(GitFact::Stash)),
            Read::Got(true) => return irreplaceable(Irreplaceable::Stashed),
            Read::Got(false) => {}
        }
        match self.ignored {
            Read::Failed => irreplaceable(Irreplaceable::Unread(GitFact::Ignored)),
            Read::Got(entries) if entries.local > 0 => irreplaceable(Irreplaceable::IgnoredLocal {
                entries: entries.local,
            }),
            Read::Got(_) => Recoverable::Restorable,
        }
    }
}

/// Why an occupant can never be taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Irreplaceable {
    /// A change or an untracked file.
    Uncommitted,
    /// Commits on no remote.
    Unpushed {
        /// How many.
        commits: u32,
    },
    /// A stash is kept.
    Stashed,
    /// Ignored files that nothing writes again.
    IgnoredLocal {
        /// How many entries.
        entries: u32,
    },
    /// A fact about the git work could not be read.
    Unread(GitFact),
    /// Nothing says where it came from, and no rule names it.
    UnknownOrigin,
    /// It holds a place that is denied.
    HoldsDenied,
    /// It holds another occupant that is irreplaceable: removing it would
    /// remove that one too.
    HoldsIrreplaceable,
}

/// Whether losing an occupant can be undone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Recoverable {
    /// A build or a tool writes it again.
    Regenerable,
    /// git has everything it holds elsewhere: it can be cloned again.
    Restorable,
    /// The user named it in an Allow rule.
    Released,
    /// It cannot, for this reason.
    Irreplaceable(Irreplaceable),
}

impl Recoverable {
    /// Whether an occupant of `kind`, allowed as `allowance`, can be had again:
    /// the one place that says it. `holds_denied` is whether the walk found a
    /// denied place inside it; `git` is what was read of it as git work (none
    /// when it is not, or was not read).
    pub fn of(
        kind: Kind,
        allowance: Allowance,
        holds_denied: bool,
        git: Option<&GitState>,
    ) -> Self {
        if holds_denied {
            return Self::Irreplaceable(Irreplaceable::HoldsDenied);
        }
        match kind.origin() {
            Origin::Regenerable => Self::Regenerable,
            Origin::GitWork => git.map_or(
                Self::Irreplaceable(Irreplaceable::Unread(GitFact::Changes)),
                GitState::judge,
            ),
            Origin::Unknown => match allowance {
                Allowance::Explicit => Self::Released,
                Allowance::Within => Self::Irreplaceable(Irreplaceable::UnknownOrigin),
            },
        }
    }
}

/// Something that holds space: where, what, how much, when it was last
/// touched, and whether losing it can be undone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occupant {
    location: Location,
    kind: Kind,
    size: Bytes,
    touched: Timestamp,
    recoverable: Recoverable,
}

impl Occupant {
    /// An occupant as the walk found it.
    pub const fn new(
        location: Location,
        kind: Kind,
        size: Bytes,
        touched: Timestamp,
        recoverable: Recoverable,
    ) -> Self {
        Self {
            location,
            kind,
            size,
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

    /// The space it takes.
    pub const fn size(&self) -> Bytes {
        self.size
    }

    /// When it was last written.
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
            Recoverable::Regenerable | Recoverable::Restorable | Recoverable::Released => {
                Classified::Deletable(Deletable(self))
            }
        }
    }
}

/// An occupant whose loss can be undone. Made by [`Occupant::classify`] only.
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

    /// The space it takes.
    pub const fn size(&self) -> Bytes {
        self.0.size()
    }

    /// When it was last written.
    pub const fn touched(&self) -> Timestamp {
        self.0.touched()
    }

    /// It made guarded after all, because it holds an irreplaceable occupant
    /// (the assessment's to say).
    pub(super) fn guard(self, why: Irreplaceable) -> Guarded {
        Guarded {
            occupant: self.0,
            why,
        }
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

    fn clean() -> GitState {
        GitState {
            changes: Read::Got(Changes::Clean),
            unpushed: Read::Got(0),
            stash: Read::Got(false),
            ignored: Read::Got(IgnoredEntries {
                regenerable: 2,
                local: 0,
            }),
        }
    }

    fn occupant(recoverable: Recoverable) -> Occupant {
        Occupant::new(
            Location::new("/w/p").unwrap(),
            Kind::Worktree,
            Bytes::new(1),
            Timestamp::from_micros(0),
            recoverable,
        )
    }

    #[test]
    fn build_output_regenerates() {
        assert_eq!(
            Recoverable::of(Kind::CargoTarget, Allowance::Within, false, None),
            Recoverable::Regenerable
        );
    }

    #[test]
    fn clean_pushed_git_work_is_restorable() {
        assert_eq!(clean().judge(), Recoverable::Restorable);
    }

    #[test]
    fn uncommitted_unpushed_stashed_or_local_git_work_is_irreplaceable() {
        let dirty = GitState {
            changes: Read::Got(Changes::Dirty),
            ..clean()
        };
        assert_eq!(
            dirty.judge(),
            Recoverable::Irreplaceable(Irreplaceable::Uncommitted)
        );
        let ahead = GitState {
            unpushed: Read::Got(3),
            ..clean()
        };
        assert_eq!(
            ahead.judge(),
            Recoverable::Irreplaceable(Irreplaceable::Unpushed { commits: 3 })
        );
        let stashed = GitState {
            stash: Read::Got(true),
            ..clean()
        };
        assert_eq!(
            stashed.judge(),
            Recoverable::Irreplaceable(Irreplaceable::Stashed)
        );
        let local = GitState {
            ignored: Read::Got(IgnoredEntries {
                regenerable: 0,
                local: 1,
            }),
            ..clean()
        };
        assert_eq!(
            local.judge(),
            Recoverable::Irreplaceable(Irreplaceable::IgnoredLocal { entries: 1 })
        );
    }

    #[test]
    fn a_fact_not_read_keeps_the_work() {
        let unread = GitState {
            unpushed: Read::Failed,
            ..clean()
        };
        assert_eq!(
            unread.judge(),
            Recoverable::Irreplaceable(Irreplaceable::Unread(GitFact::Unpushed))
        );
        assert_eq!(
            Recoverable::of(Kind::Clone, Allowance::Within, false, None),
            Recoverable::Irreplaceable(Irreplaceable::Unread(GitFact::Changes))
        );
    }

    #[test]
    fn something_of_unknown_origin_is_taken_only_when_named() {
        assert_eq!(
            Recoverable::of(Kind::Other, Allowance::Explicit, false, None),
            Recoverable::Released
        );
        assert_eq!(
            Recoverable::of(Kind::Other, Allowance::Within, false, None),
            Recoverable::Irreplaceable(Irreplaceable::UnknownOrigin)
        );
    }

    #[test]
    fn holding_a_denied_place_is_irreplaceable_whatever_the_kind() {
        assert_eq!(
            Recoverable::of(Kind::CargoTarget, Allowance::Explicit, true, None),
            Recoverable::Irreplaceable(Irreplaceable::HoldsDenied)
        );
    }

    #[test]
    fn only_an_occupant_that_can_be_had_again_is_deletable() {
        assert!(matches!(
            occupant(Recoverable::Restorable).classify(),
            Classified::Deletable(_)
        ));
        match occupant(Recoverable::Irreplaceable(Irreplaceable::Stashed)).classify() {
            Classified::Guarded(guarded) => assert_eq!(guarded.why(), Irreplaceable::Stashed),
            Classified::Deletable(_) => panic!("an irreplaceable occupant became deletable"),
        }
    }
}
