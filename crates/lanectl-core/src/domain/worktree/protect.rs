//! The facts that protect a worktree and that are not read from git: which
//! processes are inside, whether another work tree is inside, what the keeps
//! say, and the last job (rules R-W11, R-W12 and R-W13).
//!
//! ```text
//!   ProcessTable::list ─ locate(identities, [worktree key]) ─> Inside::of ─> Inside::{Clear{unplaced} | Some{count} | Unknown(InsideDoubt)}
//!                                                              (the count of the processes is the guard's, shared with the work copies)
//!   WorkspaceInspector::holds_work_tree ────────────────────> Inner::{None | Some{count} | Unknown}
//!   keeps in force ─ keep_relation ─ KeepAnswer::of ─┐
//!   Inside ──────────────────────────────────────────┼─> Protection { keep, processes, job } ─> Protected::Facts
//!   the store's job times ───────────────────────────┘                                          (Protected::Unread(Doubt) when the store could not be read)
//! ```
//!
//! # Invariants
//!
//! - Processes are told apart by where they are, not by whose they are; see
//!   [`Inside`] for what is counted and what keeps the worktree.
//! - Another work tree inside is a question of its own ([`Inner`]), because
//!   the walk it needs is long: it is asked only of a worktree that is already
//!   a candidate.
//! - Nothing here reads anything: it puts values together.
//!
//! # Errors
//!
//! None: what could not be read is a value.

use super::facts::Read;
use super::shield::Doubt;
use crate::domain::cleanup::KeepAnswer;
use crate::domain::guard::Inside;
use crate::domain::time::Timestamp;

/// Whether another work tree is inside a worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Inner {
    /// None, and every directory was looked into.
    None,
    /// This many directories hold a `.git`.
    Some {
        /// How many.
        count: u32,
    },
    /// A directory could not be looked into, so none can be ruled out.
    Unknown,
    /// The look ran out of its time before it was through, so none can be
    /// ruled out.
    TimedOut,
    /// The look was cancelled before it was through, so none can be ruled out.
    Cancelled,
}

/// The facts that protect a worktree and that git does not give.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Protection {
    /// What the keeps in force say.
    pub keep: KeepAnswer,
    /// Which processes are inside.
    pub processes: Inside,
    /// When the last job ran in the worktree or in a workspace inside it
    /// (`Got(None)` when none did), as the store says.
    pub job: Read<Option<Timestamp>>,
}

/// What collecting the protection gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Protected {
    /// The facts were collected.
    Facts(Protection),
    /// They could not be (the store could not be read): the worktree is kept
    /// for this.
    Unread(Doubt),
}
