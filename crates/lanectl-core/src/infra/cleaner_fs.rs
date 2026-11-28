//! The cleaner port over the file system.
//!
//! ```text
//!   inspect(workspace, rules)   spawn_blocking:
//!        the workspace's canonical path must be its key, and a directory; else every rule is
//!        Absent (it is not there) or Unreadable (it moved or cannot be looked at)
//!        the names of the files directly in it  ──> which markers stand beside a rule's directory
//!        for each rule, <workspace>/<dir> by symlink_metadata (a link at the top is never followed):
//!             not there                       ──> Absent
//!             cannot be looked at             ──> Unreadable
//!             a symbolic link, or not a directory ──> Redirected
//!             on another device than the workspace ──> Elsewhere
//!             a directory on the workspace's own device ──> Plain
//!        a Plain directory with `cachedir_tag`: CACHEDIR.TAG is a regular file that starts with
//!        `Signature: 8a477f597d28d172789f06886806bc55` ──> Valid, else Missing
//!   measure(workspace, dir)     spawn_blocking: the same check that it is plain, then a walk that
//!                               follows no link and adds the size of every regular file
//!   remove(workspace, dir)      spawn_blocking: the same check again, at the moment of removing,
//!                               then std::fs::remove_dir_all
//! ```
//!
//! # What the adapter decides
//!
//! - **Redirected** is a symbolic link, or anything that is not a real
//!   directory (a file, a socket): the path may lead somewhere else, or hold
//!   something that is not build output, so it is not removed.
//! - **Elsewhere** is a directory whose device id differs from the
//!   workspace's: a volume mounted inside the workspace, which a removal would
//!   empty without that being the workspace's own output.
//! - **Unreadable** is a path that could not be looked at, and a workspace
//!   whose canonical path is no longer its key (a parent became a link, or it
//!   was moved), which makes every path below it a stranger.
//!
//! # Invariants
//!
//! - It touches only `<canonical workspace>/<dir>`, where `dir` is the one
//!   validated name of an [`ArtifactDir`] (no separator, not `.` or `..`). It never removes the workspace itself,
//!   anything beside the directory, or a marker.
//! - Looking at the top of the path is always by `symlink_metadata`, which
//!   does not follow a link, and the top must be a directory and not a link.
//! - `remove` looks again immediately before it deletes: the path must still be
//!   a real directory on the workspace's own device, directly in the
//!   workspace. A directory that was swapped for a link since it was inspected
//!   is refused, with nothing removed.
//! - `std::fs::remove_dir_all` does not follow symbolic links inside what it
//!   removes: a link is unlinked, never entered, so a link in a build
//!   directory to a large directory elsewhere removes the link and nothing
//!   behind it. The standard library does this without a window between
//!   looking and deleting on the platforms lanectl runs on.
//! - `measure` walks without following a link and adds the size of regular
//!   files only, so a link to a big file outside adds nothing.
//! - The file system is read and written on tokio's blocking pool, so the
//!   async side does not block. A removal that has started is not stopped by
//!   dropping the future that awaits it.
//!
//! # Errors
//!
//! [`CleanerError::Changed`]: the workspace or the directory is not what a rule
//! may name, and nothing was removed; the source says what it is.
//! [`CleanerError::Measure`] and [`CleanerError::Remove`]: the walk or the
//! deletion failed (permissions, a file in use), and the source says where; a
//! removal may then be partial. `inspect` does not fail.

use std::io::{self, Read as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use thiserror::Error;

use super::workspace_fs::matches;
use crate::app::ports::{Cleaner, CleanerError};
use crate::domain::cleanup::{
    ArtifactCandidate, ArtifactDir, ArtifactRule, Form, MarkerState, TagState,
};
use crate::domain::ids::{RecipeName, WorkspaceKey};

/// Looks at and removes the output directories of workspaces on the local file
/// system.
#[derive(Debug, Clone, Copy, Default)]
pub struct FsCleaner;

/// What the first line of a valid `CACHEDIR.TAG` says.
const TAG_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// The file a directory holds to say it is a cache.
const TAG_FILE: &str = "CACHEDIR.TAG";

/// Why a path is not one a rule may name.
#[derive(Debug, Error)]
enum Refusal {
    #[error("the workspace {path} is not where it was: it resolves to {resolved}")]
    Moved { path: PathBuf, resolved: PathBuf },
    #[error("the workspace {path} is not a directory")]
    NotADirectory { path: PathBuf },
    #[error("{path} could not be looked at")]
    Look {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{path} is not a real directory directly in the workspace")]
    NotPlain { path: PathBuf },
    #[error("{path} is on another volume than the workspace")]
    OtherDevice { path: PathBuf },
    #[error("the blocking work did not finish")]
    Task(#[source] tokio::task::JoinError),
}

/// The workspace as it is now.
#[derive(Debug)]
struct Root {
    path: PathBuf,
    device: u64,
}

/// What looking at the workspace found.
enum Rooted {
    Ready(Root),
    /// It is not there.
    Gone,
    /// It is there but is not what its key says, or cannot be looked at.
    Unusable(Refusal),
}

/// The workspace by its key. Blocks.
fn root_of(workspace: &WorkspaceKey) -> Rooted {
    let path = PathBuf::from(workspace.as_str());
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    let resolved = match std::fs::canonicalize(&path) {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Rooted::Gone,
        Err(source) => return Rooted::Unusable(Refusal::Look { path, source }),
    };
    if resolved != path {
        return Rooted::Unusable(Refusal::Moved { path, resolved });
    }
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    match std::fs::metadata(&resolved) {
        // arch-lint: allow(no-sync-io) reason="is_dir of Metadata already read; no I/O"
        Ok(meta) if meta.is_dir() => Rooted::Ready(Root {
            device: meta.dev(),
            path: resolved,
        }),
        Ok(_) => Rooted::Unusable(Refusal::NotADirectory { path: resolved }),
        Err(source) => Rooted::Unusable(Refusal::Look {
            path: resolved,
            source,
        }),
    }
}

/// What `path`, a name directly in the workspace, is. Blocks. The top of the
/// path is not followed if it is a link.
fn form_of(root: &Root, path: &Path) -> Form {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Form::Absent,
        Err(_) => Form::Unreadable,
        // arch-lint: allow(no-sync-io) reason="is_dir of Metadata already read; no I/O"
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => Form::Redirected,
        Ok(meta) if meta.dev() != root.device => Form::Elsewhere,
        Ok(_) => Form::Plain,
    }
}

/// Whether `dir` holds a valid `CACHEDIR.TAG`: a regular file, not a link,
/// that starts with the signature. Blocks.
fn has_valid_tag(dir: &Path) -> bool {
    let path = dir.join(TAG_FILE);
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    let is_regular = std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_file());
    if !is_regular {
        return false;
    }
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    let Ok(mut file) = std::fs::File::open(&path) else {
        return false;
    };
    let mut start = vec![0_u8; TAG_SIGNATURE.len()];
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    file.read_exact(&mut start).is_ok() && start == TAG_SIGNATURE
}

/// The names of the entries directly in the workspace that are not
/// directories. Blocks. A directory that cannot be listed has none.
fn file_names(root: &Root) -> Option<Vec<String>> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    let entries = std::fs::read_dir(&root.path).ok()?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.ok()?;
        let kind = entry.file_type().ok()?;
        if !kind.is_dir() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    Some(names)
}

/// A candidate that says nothing could be learned of the rule's directory.
fn blind(recipe: &RecipeName, rule: &ArtifactRule, form: Form) -> ArtifactCandidate {
    ArtifactCandidate {
        rule: (recipe.clone(), rule.dir().clone()),
        marker: MarkerState::Missing,
        form,
        tag: if rule.cachedir_tag() {
            TagState::Missing
        } else {
            TagState::NotAsked
        },
    }
}

/// Everything `inspect` does. Blocks.
fn inspect_blocking(
    workspace: &WorkspaceKey,
    rules: &[(RecipeName, ArtifactRule)],
) -> Vec<ArtifactCandidate> {
    let root = match root_of(workspace) {
        Rooted::Ready(root) => root,
        Rooted::Gone => return all_of(rules, Form::Absent),
        Rooted::Unusable(refusal) => {
            tracing::warn!(%refusal, "a workspace cannot be looked at for cleaning");
            return all_of(rules, Form::Unreadable);
        }
    };
    let Some(names) = file_names(&root) else {
        return all_of(rules, Form::Unreadable);
    };
    rules
        .iter()
        .map(|(recipe, rule)| {
            let path = root.path.join(rule.dir().as_str());
            let form = form_of(&root, &path);
            let marker = if rule
                .beside()
                .iter()
                .any(|pattern| names.iter().any(|name| matches(pattern, name)))
            {
                MarkerState::Found
            } else {
                MarkerState::Missing
            };
            let tag = match (rule.cachedir_tag(), form) {
                (false, _) => TagState::NotAsked,
                (true, Form::Plain) if has_valid_tag(&path) => TagState::Valid,
                (true, _) => TagState::Missing,
            };
            ArtifactCandidate {
                rule: (recipe.clone(), rule.dir().clone()),
                marker,
                form,
                tag,
            }
        })
        .collect()
}

fn all_of(rules: &[(RecipeName, ArtifactRule)], form: Form) -> Vec<ArtifactCandidate> {
    rules
        .iter()
        .map(|(recipe, rule)| blind(recipe, rule, form))
        .collect()
}

/// `<workspace>/<dir>` when it is, at this moment, a real directory directly in
/// the workspace on the workspace's own device. Blocks.
fn plain_dir(workspace: &WorkspaceKey, dir: &ArtifactDir) -> Result<PathBuf, Refusal> {
    let root = match root_of(workspace) {
        Rooted::Ready(root) => root,
        Rooted::Gone => {
            return Err(Refusal::NotADirectory {
                path: PathBuf::from(workspace.as_str()),
            });
        }
        Rooted::Unusable(refusal) => return Err(refusal),
    };
    let path = root.path.join(dir.as_str());
    if path.parent() != Some(root.path.as_path()) {
        return Err(Refusal::NotPlain { path });
    }
    match form_of(&root, &path) {
        Form::Plain => Ok(path),
        Form::Elsewhere => Err(Refusal::OtherDevice { path }),
        Form::Absent | Form::Redirected => Err(Refusal::NotPlain { path }),
        Form::Unreadable => Err(Refusal::Look {
            source: io::Error::other("it could not be looked at"),
            path,
        }),
    }
}

/// The bytes of the regular files below `top`, links not followed. Blocks.
fn size_below(top: &Path) -> io::Result<u64> {
    let mut total = 0_u64;
    let mut pending = vec![top.to_path_buf()];
    while let Some(dir) = pending.pop() {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in measure)"
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in measure)"
                total = total.saturating_add(entry.metadata()?.len());
            }
        }
    }
    Ok(total)
}

fn measure_blocking(workspace: &WorkspaceKey, dir: &ArtifactDir) -> Result<u64, CleanerError> {
    let path =
        plain_dir(workspace, dir).map_err(|refusal| CleanerError::Changed(Box::new(refusal)))?;
    size_below(&path).map_err(|error| CleanerError::Measure(Box::new(error)))
}

fn remove_blocking(workspace: &WorkspaceKey, dir: &ArtifactDir) -> Result<(), CleanerError> {
    let path =
        plain_dir(workspace, dir).map_err(|refusal| CleanerError::Changed(Box::new(refusal)))?;
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in remove)"
    std::fs::remove_dir_all(&path).map_err(|error| CleanerError::Remove(Box::new(error)))
}

impl Cleaner for FsCleaner {
    async fn inspect(
        &self,
        workspace: &WorkspaceKey,
        rules: &[(RecipeName, ArtifactRule)],
    ) -> Vec<ArtifactCandidate> {
        let (key, owned) = (workspace.clone(), rules.to_vec());
        let looked = tokio::task::spawn_blocking(move || inspect_blocking(&key, &owned)).await;
        match looked {
            Ok(candidates) => candidates,
            Err(error) => {
                tracing::warn!(%error, "looking at a workspace did not finish");
                all_of(rules, Form::Unreadable)
            }
        }
    }

    async fn measure(
        &self,
        workspace: &WorkspaceKey,
        dir: &ArtifactDir,
    ) -> Result<u64, CleanerError> {
        let (key, dir) = (workspace.clone(), dir.clone());
        tokio::task::spawn_blocking(move || measure_blocking(&key, &dir))
            .await
            .map_err(|error| CleanerError::Measure(Box::new(Refusal::Task(error))))?
    }

    async fn remove(
        &self,
        workspace: &WorkspaceKey,
        dir: &ArtifactDir,
    ) -> Result<(), CleanerError> {
        let (key, dir) = (workspace.clone(), dir.clone());
        tokio::task::spawn_blocking(move || remove_blocking(&key, &dir))
            .await
            .map_err(|error| CleanerError::Remove(Box::new(Refusal::Task(error))))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory on a device other than the workspace's cannot be made in a
    /// temporary directory, so the workspace is given a device id that no
    /// directory inside it has.
    #[tokio::test]
    async fn a_directory_on_another_device_than_the_workspace_is_elsewhere() {
        let root = tempfile::tempdir().unwrap();
        let path = tokio::fs::canonicalize(root.path()).await.unwrap();
        let inner = path.join("target");
        tokio::fs::create_dir(&inner).await.unwrap();
        let device = tokio::fs::metadata(&inner).await.unwrap().dev();
        let same = Root {
            path: path.clone(),
            device,
        };
        assert_eq!(form_of(&same, &inner), Form::Plain);
        let other = Root {
            path,
            device: device.wrapping_add(1),
        };
        assert_eq!(form_of(&other, &inner), Form::Elsewhere);
    }

    #[test]
    fn a_name_that_is_a_path_cannot_be_made_into_a_directory_of_a_rule() {
        for bad in ["..", ".", "a/b", "/etc", ""] {
            assert!(ArtifactDir::new(bad).is_err(), "{bad:?}");
        }
    }
}
