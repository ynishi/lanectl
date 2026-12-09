//! What keeps a worktree whatever the terms say (rule R-W3), and what could
//! not be read.
//!
//! ```text
//!   plan ───────────────────────────────> Shield::{MainCheckout, Prunable, Locked, Kept, ProcessInside,
//!                                                   Operation, Submodules, Dirty, Unreferenced, Unknown}
//!   Inner (the question of R-W12) ──of_inner──> Option<Shield>::{HoldsWorkTree, Unknown(Doubt::Inner)}
//!   Queue::hold_for_cleaning (R-W7) ────────> Shield::InUse        (made by the use case from the hold's answer)
//!   a key that could not be made ───────────> Shield::Unknown(Doubt::Key)
//! ```
//!
//! # Invariants
//!
//! - A shield is a reason to leave a worktree alone; it is never a reason to
//!   remove one. Whatever could not be read is a [`Shield::Unknown`] that names
//!   what it was ([`Doubt`]), so a report can say it.
//! - Who decides which shield applies is one entry each: [`plan`](super::plan)
//!   for the facts of the listing, the worktree and the protection; the hold
//!   for [`Shield::InUse`]; [`Shield::of_inner`] for another work tree inside.
//!   No call site re-decides any of them.
//!
//! # Errors
//!
//! None.

use super::facts::OperationKind;
use super::protect::Inner;
use crate::domain::cleanup::KeepRef;
use crate::domain::guard::InsideDoubt;
use crate::domain::queue::InUse;

/// The fact that was not read, for a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Fact {
    /// When the worktree was made.
    Born,
    /// Whether anything is uncommitted or untracked.
    Changes,
    /// How many commits are on no remote.
    Unpushed,
    /// How many commits are on no branch, tag or remote.
    Unreferenced,
    /// Whether HEAD is in the main branch.
    Merged,
    /// Whether an operation is in progress.
    Operation,
    /// Whether there are submodules.
    Submodules,
    /// When something last moved.
    LastTouch,
}

impl Fact {
    /// The words a report uses.
    pub const fn words(self) -> &'static str {
        match self {
            Self::Born => "when it was made",
            Self::Changes => "whether it has changes",
            Self::Unpushed => "which commits are on no remote",
            Self::Unreferenced => "which commits only it reaches",
            Self::Merged => "whether it is merged",
            Self::Operation => "whether a git operation is in progress",
            Self::Submodules => "whether it has submodules",
            Self::LastTouch => "when it was last touched",
        }
    }
}

/// What could not be read or told.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Doubt {
    /// The worktree's path could not be made a key.
    Key,
    /// What the store holds (keeps, job times, the known workspaces, the hold)
    /// could not be read.
    Store,
    /// The process lanectl runs as could not be read, so no hold can be taken
    /// in its name.
    Own,
    /// Whether this keep covers the worktree could not be told.
    Keep(KeepRef),
    /// The keeps in force gave an answer that names no keep.
    KeepsUnclear,
    /// Which processes are inside could not be told.
    Processes(InsideDoubt),
    /// Whether another work tree is inside could not be told.
    Inner,
    /// The look for another work tree ran out of its time.
    InnerTimedOut,
    /// The look for another work tree was cancelled.
    InnerCancelled,
    /// Too little of the hold was left to start the removal: it would run out
    /// before the removal could finish.
    HoldShort,
    /// A workspace lanectl knows was first used inside the worktree after the
    /// group of the hold was made, so the hold does not stand on it.
    InsideChanged,
    /// A fact of the worktree could not be read.
    Fact(Fact),
}

/// A reason a worktree is left alone whatever the terms say.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Shield {
    /// It is the main checkout.
    MainCheckout,
    /// git says it can be pruned: it is already coming apart from git.
    Prunable,
    /// git says it is locked.
    Locked,
    /// Another work tree (a `.git` entry) is inside it.
    HoldsWorkTree {
        /// How many were found.
        count: u32,
    },
    /// These commits are reachable from no branch, tag or remote.
    Unreferenced {
        /// How many.
        commits: u32,
    },
    /// A git operation is in progress.
    Operation(OperationKind),
    /// It has submodules.
    Submodules,
    /// It has a change, or a file git does not track.
    Dirty,
    /// A keep in force covers it.
    Kept(KeepRef),
    /// A keep in force lies inside it.
    KeptInside(KeepRef),
    /// Processes have their working directory inside it.
    ProcessInside {
        /// How many.
        count: u32,
    },
    /// A lease, a waiting job or a hold stands on it.
    InUse(InUse),
    /// Something could not be read.
    Unknown(Doubt),
}

impl Shield {
    /// What the answer of the question "is another work tree inside" says to
    /// do: nothing for [`Inner::None`], else the shield. The one place that
    /// question is turned into a shield.
    pub fn of_inner(inner: Inner) -> Option<Self> {
        match inner {
            Inner::None => None,
            Inner::Some { count } => Some(Self::HoldsWorkTree { count }),
            Inner::Unknown => Some(Self::Unknown(Doubt::Inner)),
            Inner::TimedOut => Some(Self::Unknown(Doubt::InnerTimedOut)),
            Inner::Cancelled => Some(Self::Unknown(Doubt::InnerCancelled)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_work_tree_inside_is_a_shield_and_so_is_not_knowing() {
        assert_eq!(Shield::of_inner(Inner::None), None);
        assert_eq!(
            Shield::of_inner(Inner::Some { count: 2 }),
            Some(Shield::HoldsWorkTree { count: 2 })
        );
        assert_eq!(
            Shield::of_inner(Inner::Unknown),
            Some(Shield::Unknown(Doubt::Inner))
        );
        assert_eq!(
            Shield::of_inner(Inner::TimedOut),
            Some(Shield::Unknown(Doubt::InnerTimedOut))
        );
        assert_eq!(
            Shield::of_inner(Inner::Cancelled),
            Some(Shield::Unknown(Doubt::InnerCancelled))
        );
    }
}
