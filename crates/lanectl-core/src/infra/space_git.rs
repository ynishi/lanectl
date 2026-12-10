//! The facts of a git work tree for the reclaim of space, read with the `git`
//! of the settings.
//!
//! ```text
//!   git_state(at)
//!     changes   ──> GitWorktrees::changes               (status --porcelain: anything uncommitted or untracked)
//!     unpushed  ──> rev-list --count HEAD --branches --not --remotes
//!     stash     ──> rev-parse --verify --quiet refs/stash   exit 0 ──> true, 1 ──> false, else Failed
//!     ignored   ──> status --porcelain=v1 -z --ignored=traditional --untracked-files=normal
//!                   each `!! <path>`: a build output beside its markers, or what the system writes
//!                   (`.DS_Store`) ──> regenerable; anything else ──> local
//!                   each record of a linked worktree in `.git/worktrees` ──> local (removing the
//!                   clone would strand that worktree: its index and HEAD live there)
//! ```
//!
//! # Invariants
//!
//! - A command that could not be run, failed or was late is
//!   [`Read::Failed`]: the domain then keeps the work tree.
//! - The adapter only counts; whether the work tree may go is
//!   [`GitState::judge`](crate::domain::space::GitState)'s.
//! - An ignored entry is regenerable only when it is recognized; the unknown
//!   is local.

use std::path::{Path, PathBuf};

use super::space_fs::regenerates;
use super::worktrees_git::GitWorktrees;
use crate::app::space::GitFacts;
use crate::domain::space::{GitState, IgnoredEntries, Location};
use crate::domain::worktree::Read;

/// The arguments that count the commits of the branches no remote has.
const UNPUSHED: [&str; 6] = [
    "rev-list",
    "--count",
    "HEAD",
    "--branches",
    "--not",
    "--remotes",
];

/// The arguments whose exit code says whether a stash is kept.
const STASH: [&str; 4] = ["rev-parse", "--verify", "--quiet", "refs/stash"];

/// The arguments that list the ignored entries, one directory for a whole
/// ignored directory.
const IGNORED: [&str; 5] = [
    "status",
    "--porcelain=v1",
    "-z",
    "--ignored=traditional",
    "--untracked-files=normal",
];

/// The facts of a git work tree, read with [`GitWorktrees`].
#[derive(Debug, Clone)]
pub struct SpaceGit {
    git: GitWorktrees,
}

impl SpaceGit {
    /// An adapter reading with `git`.
    pub const fn new(git: GitWorktrees) -> Self {
        Self { git }
    }

    /// Whether a stash is kept.
    async fn stash(&self, dir: &Path) -> Read<bool> {
        match self.git.exit_code_of(dir, &STASH).await {
            Read::Got(0) => Read::Got(true),
            Read::Got(1) => Read::Got(false),
            Read::Got(_) | Read::Failed => Read::Failed,
        }
    }

    /// The ignored entries, sorted.
    async fn ignored(&self, dir: &Path) -> Read<IgnoredEntries> {
        let Read::Got(listing) = self.git.output_of(dir, &IGNORED).await else {
            return Read::Failed;
        };
        let top = dir.to_path_buf();
        let mut entries = match tokio::task::spawn_blocking(move || sorted(&top, &listing)).await {
            Ok(entries) => entries,
            Err(error) => {
                tracing::warn!(%error, "the ignored entries of a work tree were not sorted");
                return Read::Failed;
            }
        };
        let Read::Got(linked) = linked_worktrees(dir).await else {
            return Read::Failed;
        };
        entries.local = entries.local.saturating_add(linked);
        Read::Got(entries)
    }
}

/// How many linked worktrees the repository of the clone `dir` holds the
/// records of (`.git/worktrees/<name>`): each is counted as a local entry,
/// since removing the clone removes the repository those worktrees work in
/// (their index, their HEAD) while their files stay behind. Zero for a work
/// tree whose `.git` is not a directory.
async fn linked_worktrees(dir: &Path) -> Read<u32> {
    let records = dir.join(".git").join("worktrees");
    match tokio::task::spawn_blocking(move || count_records(&records)).await {
        Ok(Ok(count)) => Read::Got(count),
        Ok(Err(error)) => {
            tracing::warn!(%error, "the linked worktrees of a clone could not be listed");
            Read::Failed
        }
        Err(error) => {
            tracing::warn!(%error, "the linked worktrees of a clone were not listed");
            Read::Failed
        }
    }
}

/// How many entries `records` holds; zero when it is not there or not a
/// directory. Blocks.
fn count_records(records: &Path) -> std::io::Result<u32> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in linked_worktrees)"
    let listing = match std::fs::read_dir(records) {
        Ok(listing) => listing,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(0);
        }
        Err(error) => return Err(error),
    };
    let mut count: u32 = 0;
    for entry in listing {
        entry?;
        count = count.saturating_add(1);
    }
    Ok(count)
}

/// The ignored entries of the listing `listing` (NUL separated, as `-z`
/// prints) of the work tree `top`, sorted into the regenerable and the local.
/// Blocks.
fn sorted(top: &Path, listing: &str) -> IgnoredEntries {
    let mut entries = IgnoredEntries::default();
    for record in listing.split('\0') {
        let Some(path) = record.strip_prefix("!! ") else {
            continue;
        };
        let path = path.trim_end_matches('/');
        if path.is_empty() {
            continue;
        }
        let (parent, name) = match path.rsplit_once('/') {
            Some((parent, name)) => (top.join(parent), name),
            None => (PathBuf::from(top), path),
        };
        if regenerates(&parent, name) {
            entries.regenerable = entries.regenerable.saturating_add(1);
        } else {
            entries.local = entries.local.saturating_add(1);
        }
    }
    entries
}

impl GitFacts for SpaceGit {
    async fn git_state(&self, at: &Location) -> GitState {
        let dir = at.as_path();
        GitState {
            changes: self.git.changes(dir).await,
            unpushed: self.git.count(dir, &UNPUSHED).await,
            stash: self.stash(dir).await,
            ignored: self.ignored(dir).await,
        }
    }
}
