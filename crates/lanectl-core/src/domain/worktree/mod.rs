//! Removing the git worktrees of a project that are no longer used.
//!
//! ```text
//!   Project { name, repo, mode, terms, main_branch }          (settings)
//!        │
//!   Worktrees::list ──> Listed::{Keyed(WorktreeSeen) | Unkeyed}      (adapter, values only)
//!   Worktrees::facts ─> WorktreeFacts { Read<T> = Got | Failed }
//!   Worktrees::ignored ─> Read<Vec<IgnoredEntry>>   (CacheKind::of: only a cache may go)
//!   protection_of ────> Protected::{Facts(Protection{keep, processes, job}) | Unread(Doubt)}
//!        │
//!        ▼
//!   plan(seen, facts, ignored, protection, terms, now) ──> WorktreePlan::{Candidate | Keep(WhyKept)}
//!        │ Candidate
//!        ▼
//!   holds_work_tree ─ Shield::of_inner ─> another work tree inside keeps
//!   WorktreeGroup::of ─ Queue::hold_for_cleaning ─> InUse keeps (Shield::InUse)
//!        │ held
//!        ▼   walk again, read facts and protection again, plan again ──> remove at once
//! ```
//!
//! # Invariants
//!
//! - Anything that could not be read keeps the worktree. A failed read is a
//!   value ([`Read::Failed`], [`Inside::Unknown`], [`Inner::Unknown`],
//!   [`Doubt`]), never a zero, a `false` or an empty list.
//! - One entry for each judgment: [`plan`] says whether a worktree is a
//!   candidate and why it is kept (except for the lease, job, hold and the
//!   work trees inside); [`Inside::of`] counts the processes; [`LastTouch::of`]
//!   gives the last movement; [`Shield::of_inner`] turns the question of the
//!   work trees inside into a shield; [`WorktreeGroup::of`] makes the group the
//!   hold is taken for. No call site decides any of these again.
//! - A worktree goes only when every file git ignores in it is a cache of a
//!   kind [`CacheKind`] lists: `.gitignore` says what is not shared, not what
//!   may be deleted, and an ignored `.env` or data directory exists nowhere
//!   else.
//! - Pure: no file, process, git, environment or clock. The time is an
//!   argument, and no path text is compared (the adapter answers every
//!   question about paths); the one exception is the last name of an ignored
//!   entry, which [`CacheKind::of`] compares with the names of the kinds.
//!
//! # Errors
//!
//! [`InvalidProjectName`], [`InvalidRepoPath`], [`InvalidBranchName`] and
//! [`InvalidTerms`] for a value that cannot be made.

mod facts;
mod group;
mod hold;
mod ignored;
mod plan;
mod project;
mod protect;
mod shield;
mod terms;

pub use crate::domain::guard::{Inside, InsideDoubt};
pub use facts::{
    BranchRef, Changes, LastTouch, Listed, Merged, OperationKind, Read, WorktreeFacts, WorktreeSeen,
};
pub use group::WorktreeGroup;
pub use hold::hold_has_room;
pub use ignored::{CacheKind, IgnoredEntry, Marker, not_cache};
pub use plan::{UnmetTerm, WhyKept, WorktreePlan, plan};
pub use project::{
    BranchName, InvalidBranchName, InvalidProjectName, InvalidRepoPath, Project, ProjectName,
    RepoPath,
};
pub use protect::{Inner, Protected, Protection};
pub use shield::{Doubt, Fact, Shield};
pub use terms::{InvalidTerms, RemovalTerms};
