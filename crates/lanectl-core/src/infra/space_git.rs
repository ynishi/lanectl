//! Which files git tracks in a resource directory, for the reclaim of space,
//! read with the `git` of the settings.
//!
//! ```text
//!   tracked(at)
//!     `at` is not there                                  ──> Got(0)
//!     no entry named `.git` in `at` or any directory above it ──> Got(0)   no repository holds it
//!     ls-files -z -- . (run in `at`)                     ──> Got(how many entries it printed)
//!     the command could not be run, failed or was late   ──> Failed
//! ```
//!
//! # Invariants
//!
//! - A command that could not be run, failed or was late is [`Read::Failed`]:
//!   the domain then keeps the resource.
//! - The adapter only counts; whether the resource may go is
//!   [`Recoverable::of_tracked`](crate::domain::space::Recoverable::of_tracked)'s.
//! - It is asked only of the resource a reclaim is about to remove, right
//!   before the removal: never of every resource a walk found.
//! - git is started only when a repository may hold the place: a cache
//!   outside every work tree costs no process.

use std::io;
use std::path::Path;

use super::tree_names::WORK_TREE_MARK;
use super::workspace_fs::is_absent;
use super::worktrees_git::GitWorktrees;
use crate::app::space::GitFacts;
use crate::domain::space::Location;
use crate::domain::worktree::Read;

/// The arguments that list every file git tracks at or below the directory
/// git runs in, each ended by a NUL.
const TRACKED: [&str; 4] = ["ls-files", "-z", "--", "."];

/// Where a place lies, as far as git is concerned.
enum Standing {
    /// It is not there.
    Gone,
    /// No directory at or above it holds a `.git`.
    Outside,
    /// A directory at or above it holds a `.git`.
    Inside,
}

/// Where `at` lies. Blocks.
fn standing_of(at: &Path) -> io::Result<Standing> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in tracked)"
    match std::fs::symlink_metadata(at) {
        Ok(_) => {}
        Err(error) if is_absent(&error) => return Ok(Standing::Gone),
        Err(error) => return Err(error),
    }
    for dir in at.ancestors() {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in tracked)"
        match std::fs::symlink_metadata(dir.join(WORK_TREE_MARK)) {
            Ok(_) => return Ok(Standing::Inside),
            Err(error) if is_absent(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(Standing::Outside)
}

/// How many entries a NUL-separated listing holds.
fn entries(listing: &str) -> u32 {
    let count = listing
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// Which files git tracks in a place, read with [`GitWorktrees`].
#[derive(Debug, Clone)]
pub struct SpaceGit {
    git: GitWorktrees,
}

impl SpaceGit {
    /// An adapter reading with `git`.
    pub const fn new(git: GitWorktrees) -> Self {
        Self { git }
    }
}

impl GitFacts for SpaceGit {
    async fn tracked(&self, at: &Location) -> Read<u32> {
        let dir = at.as_path().to_path_buf();
        let standing = match tokio::task::spawn_blocking(move || standing_of(&dir)).await {
            Ok(Ok(standing)) => standing,
            Ok(Err(error)) => {
                tracing::warn!(place = %at, %error, "whether a repository holds a resource could not be read");
                return Read::Failed;
            }
            Err(error) => {
                tracing::warn!(place = %at, %error, "whether a repository holds a resource was not read");
                return Read::Failed;
            }
        };
        match standing {
            Standing::Gone | Standing::Outside => Read::Got(0),
            Standing::Inside => match self.git.output_of(at.as_path(), &TRACKED).await {
                Read::Got(listing) => Read::Got(entries(&listing)),
                Read::Failed => Read::Failed,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listing_is_counted_by_its_entries() {
        assert_eq!(entries(""), 0);
        assert_eq!(entries("a\0"), 1);
        assert_eq!(entries("a\0b/c\0"), 2);
    }
}
