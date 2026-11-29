//! The worktrees port: the git worktrees of a repository, listed, read and
//! removed.
//!
//! ```text
//!   list(repo)                      ──> Listing { repo: key of the repository's common dir,
//!                                                 worktrees: [Listed::Keyed | Listed::Unkeyed] }  (main checkout first)
//!   facts(repo, seen, main_branch)  ──> WorktreeFacts   (each fact Read::Got or Read::Failed; never an error)
//!   remove(repo, seen)              ──> Ok | RemoveError (git's own refusal, with its words)
//! ```
//!
//! # Invariants
//!
//! - The adapter judges nothing. It returns what it read as values, and a
//!   fact it could not read is [`Read::Failed`](crate::domain::worktree::Read::Failed),
//!   never a zero, a `false` or "none". Whether a worktree may be removed is
//!   [`plan`](crate::domain::worktree::plan)'s and the hold's.
//! - A worktree's path is made a key the way [`WorkspaceInspector`](super::WorkspaceInspector)
//!   makes one, so a key compares equal to a keep's, a hold's and a process's
//!   place. A path that cannot be made a key is [`Listed::Unkeyed`].
//! - [`Listing::repo`] is the key of the directory the repository's worktrees
//!   share, so two spellings of one repository are told to be one.
//! - `remove` never forces anything: git refuses a worktree with changes, a
//!   lock or a submodule, and that refusal is the answer. It has no time
//!   limit, is awaited to its end, and is not stopped when its future is
//!   dropped: a removal that is cut off leaves half a worktree. Dropping the
//!   future of `list` or `facts` loses nothing; they only read.
//!
//! # Errors
//!
//! [`WorktreesError`] when the listing could not be made; [`RemoveError`] when
//! git could not be started or refused.

use std::future::Future;

use thiserror::Error;

use super::SourceError;
use crate::domain::ids::WorkspaceKey;
use crate::domain::worktree::{BranchName, Listed, RepoPath, WorktreeFacts, WorktreeSeen};

/// What listing the worktrees of a repository gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// The directory the repository's worktrees share, as a key: two
    /// projects naming one repository give one.
    pub repo: WorkspaceKey,
    /// The worktrees, the main checkout first.
    pub entries: Vec<Listed>,
}

/// Why the worktrees of a repository could not be listed.
#[derive(Debug, Error)]
pub enum WorktreesError {
    /// git could not be started, ran past its time limit, or failed.
    #[error("the worktrees of {repo} could not be listed")]
    List {
        /// The repository.
        repo: RepoPath,
        /// What went wrong.
        #[source]
        source: SourceError,
    },
    /// git answered in a shape that is not understood.
    #[error("the answer of git about the worktrees of {repo} could not be understood")]
    Unreadable {
        /// The repository.
        repo: RepoPath,
        /// What was wrong with it.
        #[source]
        source: SourceError,
    },
}

/// Why a worktree was not removed.
#[derive(Debug, Error)]
pub enum RemoveError {
    /// git could not be started.
    #[error("git could not be started to remove {path}")]
    Start {
        /// The worktree.
        path: String,
        /// What went wrong.
        #[source]
        source: SourceError,
    },
    /// git refused. Its words are in `said`.
    #[error("git refused to remove {path}: {said}")]
    Refused {
        /// The worktree.
        path: String,
        /// What git said, trimmed.
        said: String,
    },
}

/// Reads and removes the git worktrees of a repository.
pub trait Worktrees: Send + Sync {
    /// The worktrees of the repository at `repo`, the main checkout first.
    fn list(&self, repo: &RepoPath)
    -> impl Future<Output = Result<Listing, WorktreesError>> + Send;

    /// What can be read about `seen`. `main` is the branch `merged` compares
    /// with; when it is `None`, whether the worktree is merged is not read.
    fn facts(
        &self,
        repo: &RepoPath,
        seen: &WorktreeSeen,
        main: Option<&BranchName>,
    ) -> impl Future<Output = WorktreeFacts> + Send;

    /// Removes `seen` with `git worktree remove`, without force, and waits
    /// for it to end.
    fn remove(
        &self,
        repo: &RepoPath,
        seen: &WorktreeSeen,
    ) -> impl Future<Output = Result<(), RemoveError>> + Send;
}
