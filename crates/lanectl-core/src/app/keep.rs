//! `keep` and `unkeep`: say that the build output of a place must stay, and
//! take the word back.
//!
//! ```text
//!   keep   <dir> [end] [owner]    ─ resolve_dir ─ Store::write ─ Keeps::new(stored) ─ Keeps::declare ──> Declaration
//!                                                    put_keep, WorkspaceKept appended
//!   unkeep <dir> [owner]          ─ resolve_dir ─ Store::write ─ Keeps::new(stored, settings) ─ Keeps::unkeep ──> UnkeepReport
//!                                                    delete_keep, WorkspaceUnkept appended (when one was removed)
//! ```
//!
//! # Invariants
//!
//! - Both are thin. What a declaration does to the ones there are
//!   ([`Keeps::declare`]), and which keeps still name a path after one is taken
//!   back ([`Keeps::unkeep`]), are the domain's; this module reads the stored
//!   keeps, asks, and writes what it was told to write, in one transaction.
//! - They need the store, a clock, an id source and the workspace inspector,
//!   and nothing else. The inspector only spells the place
//!   ([`WorkspaceInspector::resolve_dir`]); no workspace is looked at, so a keep
//!   may be declared for a place that does not exist yet. That the path is
//!   absolute is checked here ([`keep_path`]), before the file system is asked,
//!   because only a path of the platform can be.
//! - A path is stored in one spelling, and looked up in that spelling: the one
//!   the adapter gives a workspace key and compares a keep with
//!   ([`WorkspaceInspector::resolve_dir`]: canonical as far as it exists, the
//!   rest as written), then absolute, without a trailing separator or a `.`
//!   inside. So `keep` through a link and `unkeep` through the real path name
//!   one keep. The lines of `cleanup.keep` stay as written; they are compared
//!   by what the adapter makes of them.
//! - The event of a declaration, `WorkspaceKept`, is written with it, and the
//!   event of taking one back, `WorkspaceUnkept`, only when a declaration was
//!   removed. `unkeep` of nothing is a success that says so, and writes
//!   nothing.
//! - `unkeep` removes only the owner's own declaration. What it says still
//!   stands on the path is what [`Keeps::unkeep`] found: the declarations of
//!   other owners and the lines of the settings that are in force.
//!
//! # Errors
//!
//! [`KeepError::Path`] and [`UnkeepError::Path`]: the path is not an absolute
//! path of valid UTF-8; nothing was written. [`KeepError::Resolve`] and
//! [`UnkeepError::Resolve`]: the place could not be read for a reason other
//! than that it does not exist; nothing was written. [`KeepError::Over`]:
//! `until` is not later than now, so the keep would never count; nothing was
//! written. [`KeepError::NoIdle`]: the idle span is zero, so the keep would
//! lapse at once; nothing was written. The store failing is
//! [`KeepError::Store`] and [`UnkeepError::Store`].
//!
//! The removal of an idle keep whose place went unused is not here: the
//! daemon's slow round does it (the `keep_round` module).

use std::path::{Path, PathBuf};

use thiserror::Error;

use super::context::App;
use super::error::{KeepError, UnkeepError};
use super::ports::{Clock, IdSource, Store, WorkspaceError, WorkspaceInspector};
use crate::domain::cleanup::{
    Declaration, DeclaredKeep, Keep, KeepEnd, KeepPath, Keeps, NotDeclared,
};
use crate::domain::ids::{InvalidName, OwnerName, OwnerQuery};
use crate::domain::watch::WatchEvent;

/// Why a path cannot be a keep.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KeepPathError {
    /// The path is not absolute.
    #[error("must be an absolute path")]
    NotAbsolute,
    /// The path is not valid UTF-8, so it cannot be stored as text.
    #[error("must be valid UTF-8")]
    NotUtf8,
    /// The domain refused the path.
    #[error("is not a path")]
    Name(#[from] InvalidName),
}

/// `path` as the one spelling a keep is stored and compared in: absolute,
/// without a trailing separator or a `.` inside. Nothing is read from the file
/// system, so `..` stays as it is.
pub(super) fn keep_path(path: &Path) -> Result<KeepPath, KeepPathError> {
    if !path.is_absolute() {
        return Err(KeepPathError::NotAbsolute);
    }
    let written: PathBuf = path.components().collect();
    let text = written.to_str().ok_or(KeepPathError::NotUtf8)?;
    Ok(KeepPath::new(text)?)
}

/// Why the place given to `keep` or `unkeep` is no keep path.
#[derive(Debug)]
enum PlaceError {
    /// The path is not an absolute path of valid UTF-8.
    Path(KeepPathError),
    /// The place could not be read.
    Resolve(WorkspaceError),
}

impl From<PlaceError> for KeepError {
    fn from(error: PlaceError) -> Self {
        match error {
            PlaceError::Path(path) => Self::Path(path),
            PlaceError::Resolve(source) => Self::Resolve(source),
        }
    }
}

impl From<PlaceError> for UnkeepError {
    fn from(error: PlaceError) -> Self {
        match error {
            PlaceError::Path(path) => Self::Path(path),
            PlaceError::Resolve(source) => Self::Resolve(source),
        }
    }
}

/// What `keep` is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepRequest {
    /// The place whose build output stays. It must be absolute: the entry makes
    /// it so against the working directory.
    pub path: PathBuf,
    /// Who asks.
    pub owner: OwnerName,
    /// How the keep ends.
    pub end: KeepEnd,
}

/// What `unkeep` is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnkeepRequest {
    /// The place, spelled in any way that names it as `keep` was given (a link
    /// to it, or the place itself, for instance).
    pub path: PathBuf,
    /// Whose declaration to take back. It names a declaration that is there,
    /// so a name of the form `run-<number>` is accepted: a declaration made
    /// under it before that form was refused can still be taken back.
    pub owner: OwnerQuery,
}

/// What `unkeep` did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct UnkeepReport {
    /// The place.
    pub path: KeepPath,
    /// Whose declaration was asked to be taken back.
    pub owner: OwnerQuery,
    /// The declaration that was removed; `None` when the owner had none on the
    /// path, which is a success.
    pub removed: Option<DeclaredKeep>,
    /// The keeps in force that still name the path.
    pub standing: Vec<Keep>,
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    I: IdSource,
    W: WorkspaceInspector,
{
    /// The place `given` as it is stored and looked up: absolute (checked
    /// first, before the file system is asked), spelled as the adapter spells
    /// a workspace, and written one way.
    async fn place(&self, given: &Path) -> Result<KeepPath, PlaceError> {
        let written = keep_path(given).map_err(PlaceError::Path)?;
        let resolved = self
            .ports
            .workspaces
            .resolve_dir(Path::new(written.as_str()))
            .await
            .map_err(PlaceError::Resolve)?;
        keep_path(&resolved).map_err(PlaceError::Path)
    }

    /// Declares that the build output of `request.path` stays, for the owner,
    /// until it ends as `request.end` says. The owner declaring the path again
    /// replaces their own declaration (which renews an idle keep).
    ///
    /// # Errors
    ///
    /// [`KeepError`] when the path is not an absolute path, when the place
    /// cannot be read, when the end is a time not later than now or an idle
    /// span of zero, or when the store fails.
    pub async fn keep(&self, request: KeepRequest) -> Result<Declaration, KeepError> {
        let path = self.place(&request.path).await?;
        let (id, now) = (self.ports.ids.keep_id(), self.ports.clock.now());
        let KeepRequest { owner, end, .. } = request;
        let declared = self
            .ports
            .store
            .write(move |tx| {
                let keeps = Keeps::new(tx.keeps()?, []);
                let declared = keeps.declare(id, path, owner, now, end);
                if let Ok(declaration) = &declared {
                    let keep = &declaration.keep;
                    tx.put_keep(keep)?;
                    tx.append_watch_event(&WatchEvent::WorkspaceKept {
                        at: now,
                        path: keep.path.clone(),
                        by: keep.owner.clone(),
                        end: keep.end,
                    })?;
                }
                Ok(declared)
            })
            .await?;
        declared.map_err(|refused| match refused {
            NotDeclared::UntilNotAfterNow => KeepError::Over,
            NotDeclared::IdleIsZero => KeepError::NoIdle,
        })
    }

    /// Takes back the owner's declaration of `request.path`, and says which
    /// other keeps still name it.
    ///
    /// # Errors
    ///
    /// [`UnkeepError`] when the path is not an absolute path, when the place
    /// cannot be read, or when the store fails.
    pub async fn unkeep(&self, request: UnkeepRequest) -> Result<UnkeepReport, UnkeepError> {
        let path = self.place(&request.path).await?;
        let now = self.ports.clock.now();
        let lines = self.settings.cleanup().keep().to_vec();
        let owner = request.owner;
        let report = self
            .ports
            .store
            .write(move |tx| {
                let keeps = Keeps::new(tx.keeps()?, lines);
                let done = keeps.unkeep(&path, &owner, now);
                if let Some(removed) = &done.removed {
                    tx.delete_keep(removed.id)?;
                    tx.append_watch_event(&WatchEvent::WorkspaceUnkept {
                        at: now,
                        path: path.clone(),
                        by: removed.owner.clone(),
                        lapsed: None,
                    })?;
                }
                Ok(UnkeepReport {
                    path,
                    owner,
                    removed: done.removed,
                    standing: done.standing,
                })
            })
            .await?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(raw: &str) -> Result<KeepPath, KeepPathError> {
        keep_path(Path::new(raw))
    }

    #[test]
    fn an_absolute_path_is_kept_and_written_one_way() {
        let plain = KeepPath::new("/work/a").unwrap();
        assert_eq!(written("/work/a"), Ok(plain.clone()));
        assert_eq!(written("/work/a/"), Ok(plain.clone()));
        assert_eq!(written("/work/./a"), Ok(plain.clone()));
        assert_eq!(written("/work//a"), Ok(plain));
        assert_eq!(written("/"), Ok(KeepPath::new("/").unwrap()));
    }

    #[test]
    fn a_dot_dot_is_not_resolved_without_the_file_system() {
        assert_eq!(
            written("/work/a/../b"),
            Ok(KeepPath::new("/work/a/../b").unwrap())
        );
    }

    #[test]
    fn a_relative_path_is_refused() {
        assert_eq!(written("work/a"), Err(KeepPathError::NotAbsolute));
        assert_eq!(written("."), Err(KeepPathError::NotAbsolute));
        assert_eq!(written(""), Err(KeepPathError::NotAbsolute));
    }
}
