//! The workspace port: turning a directory into a key, and finding which
//! recipes fit it.
//!
//! ```text
//!   dir (or the current one) ──> locate(dir, recipes) ──> Located
//!                                                          ├─ key       the WorkspaceKey the domain compares
//!                                                          ├─ location  where the child runs (opaque here)
//!                                                          └─ detected  recipes whose marker files exist
//!
//!   target key + known keys ──> overlapping(target, known) ──> WorkspaceGroup
//!                                (the known workspaces that contain the target or lie inside it)
//!
//!   workspace key + keeps ──> keep_relation(workspace, keeps) ──> one KeepRelation per keep
//!                              (Covers | Inside | Apart | Unknown, by the paths)
//!
//!   workspace key + target rules ──> target_match(workspace, rules) ──> TargetMatch
//!                              (the rule whose `under` holds the workspace; the deepest one wins;
//!                               None when none does; Unknown when it could not be told)
//!
//!   dir given to keep / unkeep ──> resolve_dir(dir) ──> the dir spelled as keys and keep_relation spell it
//! ```
//!
//! # Invariants
//!
//! - Two spellings of one directory give one [`WorkspaceKey`], so the domain's
//!   equality of keys is equality of workspaces. The normalizing is the
//!   adapter's, because it needs the file system.
//! - [`WorkspaceLocation`] is read only by the adapter that made it and by the
//!   [`Runner`](super::Runner) that starts a child there. A use case carries it
//!   from one to the other and does not look inside.
//! - The marker patterns of a recipe are matched by the adapter; the use case
//!   receives the names of the recipes that matched.
//! - [`WorkspaceInspector::locate`] is `async` and does not block the polling
//!   thread. Dropping its future loses nothing; it only reads.
//! - Which workspaces overlap is a question about paths, so the adapter answers
//!   it: [`WorkspaceInspector::overlapping`] gives the known workspaces that
//!   are an ancestor or a descendant of the target, by path components (not by
//!   text, so `/a/bc` is not inside `/a/b`), in a
//!   [`WorkspaceGroup`] with the target. It never fails: keys are canonical
//!   paths already, and a key that is no path of the platform overlaps nothing.
//! - How a keep stands to a workspace is a question about paths too, so the
//!   adapter answers it, one [`KeepRelation`] for each keep and in the order of
//!   the keeps. The workspace is the target itself, not its group. A keep that
//!   is the workspace or contains it `Covers` it; one inside it is `Inside`;
//!   one that does neither is `Apart`. A keep path that does not exist now is
//!   not unreadable: it is compared as written after the part that exists, so
//!   it covers no workspace that exists, and one written under the workspace
//!   is `Inside`. One whose path could not be read is `Unknown`. The answer is a value and the adapter decides nothing more
//!   with it: whether a keep counts at all is
//!   [`Keeps::in_force`](crate::domain::cleanup::Keeps::in_force)'s, and what
//!   the relations add up to is
//!   [`KeepAnswer::of`](crate::domain::cleanup::KeepAnswer::of)'s.
//! - A place a keep is declared or taken back for is spelled by
//!   [`WorkspaceInspector::resolve_dir`] before it is stored or looked up, the
//!   way keys and [`keep_relation`](WorkspaceInspector::keep_relation) read a
//!   place, so two spellings of one place are one keep. A place that does not
//!   exist now is not an error (a keep may be declared before its directory
//!   is made); one that cannot be read is
//!   [`WorkspaceError::Locate`], and nothing is stored under a guess.
//!
//! # Errors
//!
//! [`WorkspaceError::Locate`] means the directory could not be read or does not
//! exist (for [`WorkspaceInspector::resolve_dir`]: could not be read);
//! [`WorkspaceError::Key`] means the normalized name was not a valid key.

use std::future::Future;
use std::path::{Path, PathBuf};

use thiserror::Error;

use super::SourceError;
use crate::app::CleanCancel;
use crate::domain::cleanup::{Keep, KeepRelation, TargetMatch, TargetRule, WorkspaceGroup};
use crate::domain::ids::{InvalidName, RecipeName, WorkspaceKey};
use crate::domain::recipe::Recipes;
use crate::domain::time::Span;
use crate::domain::worktree::Inner;

/// Where a command runs: the directory the runner starts the child in.
///
/// A use case passes it from the inspector to the runner without reading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceLocation(PathBuf);

impl WorkspaceLocation {
    /// A location that is the directory `dir`.
    pub fn new(dir: PathBuf) -> Self {
        Self(dir)
    }

    /// The directory the child starts in. A use case does not call this.
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

/// What looking at a workspace found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    /// The normalized name of the workspace.
    pub key: WorkspaceKey,
    /// Where the child runs.
    pub location: WorkspaceLocation,
    /// The recipes whose marker files exist in the workspace.
    pub detected: Vec<RecipeName>,
}

/// Why a workspace could not be located.
#[derive(Debug, Error)]
pub enum WorkspaceError {
    /// The directory could not be read, or does not exist.
    #[error("the workspace directory could not be read")]
    Locate(#[source] SourceError),
    /// The normalized name was not a valid workspace key.
    #[error("the workspace has no valid key")]
    Key(#[from] InvalidName),
}

/// Reads the file system to locate a workspace.
pub trait WorkspaceInspector: Send + Sync {
    /// Locates `dir`, or the current directory when `None`, and matches the
    /// marker patterns of `recipes` against it.
    fn locate(
        &self,
        dir: Option<&Path>,
        recipes: &Recipes,
    ) -> impl Future<Output = Result<Located, WorkspaceError>> + Send;

    /// The group of `target`: the workspaces among `known` that contain it or
    /// lie inside it, with the target itself.
    fn overlapping(
        &self,
        target: &WorkspaceKey,
        known: &[WorkspaceKey],
    ) -> impl Future<Output = WorkspaceGroup> + Send;

    /// How each of `keeps` stands to `workspace`, one [`KeepRelation`] for each
    /// keep and in its order: the keep is the workspace or contains it, is
    /// inside it, is apart from it, or its path could not be read.
    fn keep_relation(
        &self,
        workspace: &WorkspaceKey,
        keeps: &[Keep],
    ) -> impl Future<Output = Vec<KeepRelation>> + Send;

    /// Which of the target `rules` holds `workspace`: the one whose `under`
    /// directory is the workspace or contains it, by path components and after
    /// the directory is made canonical as far as it exists, and the deepest one
    /// when several do. [`TargetMatch::None`] when none does (a directory that
    /// does not exist holds nothing); [`TargetMatch::Unknown`] when it could not
    /// be told (a directory that could not be read, or a look that did not
    /// finish), which is never answered as `None`: what it means is the
    /// domain's ([`means_for`](crate::domain::cleanup::means_for)).
    fn target_match(
        &self,
        workspace: &WorkspaceKey,
        rules: &[TargetRule],
    ) -> impl Future<Output = TargetMatch> + Send;

    /// The keys among `candidates` that lie inside `outer`, by path
    /// components (not by text: `/a/bc` is not inside `/a/b`). `outer` itself
    /// is not in the answer. It never fails: a key that is no path of the
    /// platform lies inside nothing.
    fn inside(
        &self,
        outer: &WorkspaceKey,
        candidates: &[WorkspaceKey],
    ) -> impl Future<Output = Vec<WorkspaceKey>> + Send;

    /// Whether another work tree lies inside `root`: a directory below it
    /// that has an entry named `.git`. It walks to any depth, skips no
    /// directory by its name (`node_modules` and ignored directories included),
    /// does not enter a `.git` or a work tree it found, and does not follow a
    /// link. A directory it could not look into, or that is on another device,
    /// makes the answer [`Inner::Unknown`]; the `.git` of `root` itself is not
    /// counted. This is a question of its own, apart from the finding of work
    /// trees for a cleaning, which stops at a depth and skips build output.
    ///
    /// The walk has a `limit` of time and the caller's `cancel`: when the time
    /// runs out the answer is [`Inner::TimedOut`], when the cancel is raised it
    /// is [`Inner::Cancelled`], never "none".
    fn holds_work_tree(
        &self,
        root: &WorkspaceKey,
        limit: Span,
        cancel: &CleanCancel,
    ) -> impl Future<Output = Inner> + Send;

    /// `dir` spelled the way a workspace key and [`keep_relation`] spell a
    /// place: the part of it that exists made canonical, the rest as written.
    /// A place that does not exist is not an error; one that cannot be read
    /// is.
    ///
    /// [`keep_relation`]: Self::keep_relation
    fn resolve_dir(
        &self,
        dir: &Path,
    ) -> impl Future<Output = Result<PathBuf, WorkspaceError>> + Send;
}
