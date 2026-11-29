//! What the adapter read about one worktree, as values (rule R-W6), and the
//! time of the last movement in it (rule R-W5).
//!
//! ```text
//!   Worktrees::list ──> Listed::Keyed(WorktreeSeen) | Listed::Unkeyed{shown}
//!   Worktrees::facts(WorktreeSeen) ──> WorktreeFacts { each fact: Read<T> = Got(T) | Failed }
//!   LastTouch::of(commit, head_at, reflog_at, job) ──> LastTouch::At(t) | Unknown
//! ```
//!
//! # Invariants
//!
//! - A fact that could not be read is [`Read::Failed`], never a zero, a
//!   `false`, an empty list or "none": the rules that use it say what a failed
//!   read means, and for a shield it keeps the worktree.
//! - A worktree that could not be made a workspace key is [`Listed::Unkeyed`],
//!   and only a keyed one is a [`WorktreeSeen`]: whatever is compared with a
//!   keep, a hold or a process is compared by key, so a worktree with no key
//!   never reaches those questions.
//! - The last movement is the newest of the time of the HEAD commit, the
//!   update times of git's `HEAD` and (when there is one) `logs/HEAD` of the
//!   worktree, and the last job lanectl ran in it. The index is not counted:
//!   merely looking at a worktree can change it. A reflog that is not there is
//!   not counted and is not a failure; a fact that could not be read makes the
//!   whole answer [`LastTouch::Unknown`].
//!
//! # Errors
//!
//! None: a value that could not be read is a value.

use super::project::BranchName;
use crate::domain::ids::WorkspaceKey;
use crate::domain::time::Timestamp;

/// A fact the adapter read, or the fact that it could not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read<T> {
    /// It was read.
    Got(T),
    /// It could not be read (a failed command, a time limit, a file that could
    /// not be looked at).
    Failed,
}

impl<T> Read<T> {
    /// The value, when it was read.
    pub fn got(self) -> Option<T> {
        match self {
            Self::Got(value) => Some(value),
            Self::Failed => None,
        }
    }
}

/// Whether the worktree has anything not committed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Changes {
    /// Nothing is modified and nothing is untracked.
    Clean,
    /// A change, or a file git does not track and does not ignore.
    Dirty,
}

/// Whether HEAD is in the branch `merged` compares with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Merged {
    /// HEAD is an ancestor of the branch.
    Yes,
    /// It is not.
    No,
}

/// A git operation that was started and not finished in a worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationKind {
    /// A merge.
    Merge,
    /// A rebase.
    Rebase,
    /// A cherry-pick.
    CherryPick,
    /// A revert.
    Revert,
    /// A bisect.
    Bisect,
    /// A series of picks or reverts that is stopped (`sequencer`).
    Sequencer,
}

impl OperationKind {
    /// The name shown in a report.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
            Self::Bisect => "bisect",
            Self::Sequencer => "sequencer",
        }
    }
}

/// What a worktree has checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchRef {
    /// A branch.
    Branch(BranchName),
    /// A commit, on no branch.
    Detached,
}

impl BranchRef {
    /// The branch, when there is one.
    pub const fn name(&self) -> Option<&BranchName> {
        match self {
            Self::Branch(name) => Some(name),
            Self::Detached => None,
        }
    }
}

/// A worktree as `git worktree list` showed it, with a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeSeen {
    /// The worktree as a workspace: what keeps, holds and processes are
    /// compared with.
    pub key: WorkspaceKey,
    /// The path as git printed it, for a report.
    pub shown: String,
    /// The commit HEAD points at, as text (empty when git printed none).
    pub head: String,
    /// What is checked out.
    pub branch: BranchRef,
    /// Whether this is the main checkout (the first entry).
    pub main: bool,
    /// Whether git says it is locked.
    pub locked: bool,
    /// Whether git says it can be pruned (its directory is gone or moved).
    pub prunable: bool,
}

/// One entry of the listing: a worktree with a key, or one that has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listed {
    /// A worktree that can be asked about.
    Keyed(WorktreeSeen),
    /// A worktree whose path (or whose entry) could not be made a key. It is
    /// kept, and nothing is asked about it.
    Unkeyed {
        /// The path as git printed it.
        shown: String,
        /// Whether git says it can be pruned (its directory is gone, which is
        /// also why it has no key).
        prunable: bool,
        /// Whether git says it is locked.
        locked: bool,
    },
}

/// What the adapter read about one worktree besides the listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeFacts {
    /// When the worktree's directory was made.
    pub born: Read<Timestamp>,
    /// Whether anything is uncommitted or untracked.
    pub changes: Read<Changes>,
    /// How many commits reachable from HEAD are on no remote.
    pub unpushed: Read<u32>,
    /// How many commits reachable from HEAD are on no branch, tag or remote:
    /// the commits that would be lost with the worktree.
    pub unreferenced: Read<u32>,
    /// Whether HEAD is in the branch `merged` compares with.
    pub merged: Read<Merged>,
    /// A git operation in progress.
    pub operation: Read<Option<OperationKind>>,
    /// Whether the worktree has submodules.
    pub submodules: Read<bool>,
    /// The time of the HEAD commit.
    pub commit_at: Read<Timestamp>,
    /// The update time of git's `HEAD` of the worktree.
    pub head_at: Read<Timestamp>,
    /// The update time of the worktree's reflog; `Got(None)` when it has none.
    pub reflog_at: Read<Option<Timestamp>>,
}

/// When something last moved in a worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastTouch {
    /// The newest of the times that count.
    At(Timestamp),
    /// A time that counts could not be read.
    Unknown,
}

impl LastTouch {
    /// The newest of the four times, or [`LastTouch::Unknown`] when any of them
    /// could not be read. A reflog or a job that is not there (`Got(None)`)
    /// is left out and is not a failure.
    pub fn of(
        commit: Read<Timestamp>,
        head_at: Read<Timestamp>,
        reflog_at: Read<Option<Timestamp>>,
        job: Read<Option<Timestamp>>,
    ) -> Self {
        let (Read::Got(commit), Read::Got(head_at), Read::Got(reflog_at), Read::Got(job)) =
            (commit, head_at, reflog_at, job)
        else {
            return Self::Unknown;
        };
        let newest = std::iter::once(head_at)
            .chain(reflog_at)
            .chain(job)
            .fold(commit, Timestamp::max);
        Self::At(newest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Read::{Failed, Got};

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_micros(secs * 1_000_000)
    }

    #[test]
    fn the_last_touch_is_the_newest_time_that_counts() {
        let cases = [
            (Got(at(10)), Got(at(20)), Got(None), Got(None), at(20)),
            (Got(at(30)), Got(at(20)), Got(None), Got(None), at(30)),
            (
                Got(at(10)),
                Got(at(20)),
                Got(Some(at(25))),
                Got(None),
                at(25),
            ),
            (
                Got(at(10)),
                Got(at(20)),
                Got(None),
                Got(Some(at(40))),
                at(40),
            ),
            (
                Got(at(50)),
                Got(at(20)),
                Got(Some(at(25))),
                Got(Some(at(40))),
                at(50),
            ),
        ];
        for (commit, head, reflog, job, expected) in cases {
            assert_eq!(
                LastTouch::of(commit, head, reflog, job),
                LastTouch::At(expected)
            );
        }
    }

    #[test]
    fn a_time_that_could_not_be_read_makes_the_last_touch_unknown() {
        let all = (
            Got(at(10)),
            Got(at(20)),
            Got(Some(at(25))),
            Got(Some(at(40))),
        );
        let cases = [
            (Failed, all.1, all.2, all.3),
            (all.0, Failed, all.2, all.3),
            (all.0, all.1, Failed, all.3),
            (all.0, all.1, all.2, Failed),
        ];
        for (commit, head, reflog, job) in cases {
            assert_eq!(LastTouch::of(commit, head, reflog, job), LastTouch::Unknown);
        }
    }

    #[test]
    fn a_missing_reflog_is_not_a_failure() {
        assert_eq!(
            LastTouch::of(Got(at(1)), Got(at(2)), Got(None), Got(None)),
            LastTouch::At(at(2))
        );
    }
}
