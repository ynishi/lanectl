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
//!   dir a history is asked for ──> resolve_dir(dir) ──> the dir spelled as keys spell it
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
//! - A place a history is asked for is spelled by
//!   [`WorkspaceInspector::resolve_dir`] the way keys read a place, so two
//!   spellings of one place are one workspace. A place that does not exist now
//!   is not an error; one that cannot be read is [`WorkspaceError::Locate`].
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
use crate::domain::cleanup::WorkspaceGroup;
use crate::domain::ids::{InvalidName, RecipeName, WorkspaceKey};
use crate::domain::recipe::Recipes;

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

    /// `dir` spelled the way a workspace key spells a place: the part of it
    /// that exists made canonical, the rest as written. A place that does not
    /// exist is not an error; one that cannot be read is.
    fn resolve_dir(
        &self,
        dir: &Path,
    ) -> impl Future<Output = Result<PathBuf, WorkspaceError>> + Send;
}
