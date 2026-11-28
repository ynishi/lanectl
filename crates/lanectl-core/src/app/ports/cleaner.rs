//! The cleaner port: looking at the build output of a workspace and removing
//! it.
//!
//! ```text
//!   inspect(workspace, rules)  ──> one ArtifactCandidate per rule      (never fails)
//!   measure(workspace, dir)    ──> the bytes the directory holds       Result<u64, CleanerError>
//!   remove(workspace, dir)     ──> the directory is gone               Result<(), CleanerError>
//! ```
//!
//! # Invariants
//!
//! - The cleaner only ever touches `<workspace>/<dir>`, where `dir` is the one
//!   validated name of an [`ArtifactDir`]. It never follows a link at that
//!   path, never touches the workspace itself or anything beside the
//!   directory, and deletes nothing it has not just found to be a plain
//!   directory inside the workspace.
//! - What a directory is, on which volume, with which marker and which tag is
//!   decided here and reported in an [`ArtifactCandidate`]; what is done about
//!   it is [`ArtifactRule::select`](crate::domain::cleanup::ArtifactRule::select)'s.
//!   What counts as redirected, elsewhere or unreadable is the adapter's
//!   decision and is written in its doc.
//! - [`Cleaner::inspect`] does not fail: a directory that cannot be looked at
//!   is reported as such. [`Cleaner::remove`] looks again before it deletes, so
//!   a directory that was replaced since it was inspected is refused.
//! - Every method is `async` and does not block the polling thread; an adapter
//!   moves its file system work to a thread meant for blocking. Dropping the
//!   future of [`Cleaner::remove`] does not stop a removal that has started: it
//!   goes on on its thread and may be left half done, which is why the use case
//!   holds the workspace in the queue while it runs. Dropping the others loses
//!   nothing, since they only read.
//!
//! # Errors
//!
//! [`CleanerError::Measure`] and [`CleanerError::Remove`] say which step failed
//! and keep why. [`CleanerError::Changed`] means the directory is no longer
//! what it was when it was inspected, and nothing was removed.

use std::future::Future;

use thiserror::Error;

use super::SourceError;
use crate::domain::cleanup::{ArtifactCandidate, ArtifactDir, ArtifactRule};
use crate::domain::ids::{RecipeName, WorkspaceKey};

/// Why a directory could not be measured or removed.
#[derive(Debug, Error)]
pub enum CleanerError {
    /// The directory could not be measured.
    #[error("the directory could not be measured")]
    Measure(#[source] SourceError),
    /// The directory could not be removed, or only partly.
    #[error("the directory could not be removed")]
    Remove(#[source] SourceError),
    /// The directory is not what it was when it was inspected, or what a rule
    /// may name, and was left alone.
    #[error("the directory is no longer a plain directory of the workspace")]
    Changed(#[source] SourceError),
}

/// Looks at and removes the output directories of a workspace.
pub trait Cleaner: Send + Sync {
    /// What `<workspace>/<dir>` is for each rule, with the recipe that names
    /// it: one candidate per rule, in the order given.
    fn inspect(
        &self,
        workspace: &WorkspaceKey,
        rules: &[(RecipeName, ArtifactRule)],
    ) -> impl Future<Output = Vec<ArtifactCandidate>> + Send;

    /// The bytes held by the files below `<workspace>/<dir>`, links not
    /// followed.
    ///
    /// # Errors
    ///
    /// [`CleanerError::Measure`] when the directory cannot be walked, or
    /// [`CleanerError::Changed`] when it is not a plain directory any more.
    fn measure(
        &self,
        workspace: &WorkspaceKey,
        dir: &ArtifactDir,
    ) -> impl Future<Output = Result<u64, CleanerError>> + Send;

    /// Removes `<workspace>/<dir>` and everything below it.
    ///
    /// # Errors
    ///
    /// [`CleanerError::Changed`] when, at the moment of removing, the path is
    /// not a plain directory inside the workspace (nothing was removed), or
    /// [`CleanerError::Remove`] when the removal failed.
    fn remove(
        &self,
        workspace: &WorkspaceKey,
        dir: &ArtifactDir,
    ) -> impl Future<Output = Result<(), CleanerError>> + Send;
}
