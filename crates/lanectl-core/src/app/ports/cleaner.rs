//! The cleaner port: finding where a workspace's build output is, looking at
//! it and removing it.
//!
//! ```text
//!   places(workspace, recipes, boundaries)        ──> Places { found, unreadable }          (never fails)
//!        the directories of the workspace where a recipe's marker file stands
//!   inspect(workspace, place, rules, boundaries)  ──> one ArtifactCandidate per rule      (never fails)
//!   holds_boundary(workspace, place, boundaries, outputs)  ──> BoundaryAnswer  (what a tool is asked before it is given the place)
//!   measure(workspace, place, dir)                ──> the bytes the directory holds       Result<u64, CleanerError>
//!   remove(workspace, place, dir)                 ──> the directory is gone               Result<(), CleanerError>
//! ```
//!
//! # Invariants
//!
//! - The cleaner only ever touches `<workspace>/<place>/<dir>`, where `place` is
//!   a [`PlaceDir`] (a relative path of names the domain validated, the
//!   workspace itself when empty) and `dir` is the one validated name of an
//!   [`ArtifactDir`]. It never follows a link on the way or at that path, never
//!   touches the workspace itself or anything beside the directory, and
//!   deletes nothing it has not just found to be a plain directory inside the
//!   workspace.
//! - What a directory is, on which volume, with which marker and which tag, and
//!   whether a boundary is in it, is decided here and reported in an
//!   [`ArtifactCandidate`]; what is done about it is
//!   [`ArtifactRule::select`](crate::domain::cleanup::ArtifactRule::select)'s.
//!   What counts as redirected, elsewhere or unreadable is the adapter's
//!   decision and is written in its doc.
//! - Where a boundary is (a keep inside the workspace, another workspace) is
//!   given as [`Boundaries`], and whether one is in a directory is the
//!   adapter's answer, a
//!   [`BoundaryAnswer`](crate::domain::cleanup::BoundaryAnswer), for each
//!   directory it is asked about; what that means for the directory is
//!   [`Boundaries::allows`]'s. [`Cleaner::places`] stops at a boundary (it does
//!   not go into one), and [`Cleaner::inspect`] reports whether an output
//!   directory holds one; the two questions differ on purpose, see
//!   [`BoundaryAnswer`](crate::domain::cleanup::BoundaryAnswer).
//! - What could not be read is never taken for nothing found: a directory
//!   [`Cleaner::places`] could not read, or could not tell whether it is a
//!   boundary, is in [`Places::unreadable`], and a directory
//!   [`Cleaner::inspect`] could not look at is
//!   [`Form::Unreadable`](crate::domain::cleanup::Form::Unreadable) or has
//!   [`BoundaryAnswer::Unreadable`](crate::domain::cleanup::BoundaryAnswer::Unreadable).
//! - [`Cleaner::places`] and [`Cleaner::inspect`] do not fail: what cannot be
//!   looked at is said in what they return. [`Cleaner::remove`] looks again
//!   before it deletes, so a directory that was replaced since it was inspected
//!   is refused.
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
use crate::domain::cleanup::{
    ArtifactCandidate, ArtifactDir, ArtifactRule, Boundaries, BoundaryAnswer, PlaceDir,
    PlaceRecipe, Places,
};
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
    /// Where in `workspace` each of `recipes` has its marker file: the
    /// workspace itself and the directories below it, down to a depth the
    /// adapter limits, without following a link and without going into an
    /// output directory a recipe names, `.git`, `node_modules` or a boundary
    /// (a directory that is one, which includes a work tree of its own: a
    /// directory that directly holds a `.git`).
    fn places(
        &self,
        workspace: &WorkspaceKey,
        recipes: &[PlaceRecipe],
        boundaries: &Boundaries,
    ) -> impl Future<Output = Places> + Send;

    /// What `<workspace>/<place>/<dir>` is for each rule, with the recipe that
    /// names it: one candidate per rule, in the order given.
    fn inspect(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        rules: &[(RecipeName, ArtifactRule)],
        boundaries: &Boundaries,
    ) -> impl Future<Output = Vec<ArtifactCandidate>> + Send;

    /// Whether `<workspace>/<place>` holds a boundary: one of the `boundaries`
    /// is at it or below it (compared by path, with no walk), or a work tree of
    /// its own (a directory that directly holds a `.git`) lies below it. A
    /// `.git` that the directory itself holds is not a boundary of it: a
    /// workspace is a work tree. The search for a work tree of its own does not
    /// go into the directories no walk of a source tree goes into
    /// (`.git`, `node_modules`) or into the output directories `outputs` names
    /// (the ones of the recipes found: they are not source, and a `.git` that
    /// a build left in one is not a work tree to go around), and goes down a
    /// bounded number of levels. This is what a tool is asked about before it
    /// is given the directory, and the answer is turned into a passage by
    /// [`Boundaries::allows`](crate::domain::cleanup::Boundaries::allows).
    /// What could not be looked at is
    /// [`BoundaryAnswer::Unreadable`](crate::domain::cleanup::BoundaryAnswer::Unreadable).
    fn holds_boundary(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        boundaries: &Boundaries,
        outputs: &[ArtifactDir],
    ) -> impl Future<Output = BoundaryAnswer> + Send;

    /// The bytes held by the files below `<workspace>/<place>/<dir>`, links not
    /// followed.
    ///
    /// # Errors
    ///
    /// [`CleanerError::Measure`] when the directory cannot be walked, or
    /// [`CleanerError::Changed`] when it is not a plain directory any more.
    fn measure(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        dir: &ArtifactDir,
    ) -> impl Future<Output = Result<u64, CleanerError>> + Send;

    /// Removes `<workspace>/<place>/<dir>` and everything below it.
    ///
    /// # Errors
    ///
    /// [`CleanerError::Changed`] when, at the moment of removing, the path is
    /// not a plain directory inside the workspace (nothing was removed), or
    /// [`CleanerError::Remove`] when the removal failed.
    fn remove(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        dir: &ArtifactDir,
    ) -> impl Future<Output = Result<(), CleanerError>> + Send;
}
