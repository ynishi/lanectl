//! The workspace port over the file system.
//!
//! ```text
//!   locate(dir | current dir, recipes)
//!       spawn_blocking:
//!         canonicalize ──> must be a directory ──> names of its direct entries (not directories)
//!         each recipe: does any `detect` pattern match any name?
//!       ──> Located { key: the canonical path, location: the canonical path, detected }
//!
//!   overlapping(target, known)
//!       the known keys that are an ancestor or a descendant of the target, by path components
//!       ──> WorkspaceGroup { target, overlapping }     (no file system is read)
//!
//!   keep_relation(workspace, keeps)
//!       spawn_blocking, for each keep:
//!         canonicalize as much of the keep's path as exists, the rest as written
//!         workspace is the keep or inside it  ──> Covers
//!         keep is inside the workspace        ──> Inside
//!         neither                             ──> Apart       (a path that is not there is not unreadable)
//!         the existing part could not be read ──> Unknown
//!
//!   target_match(workspace, rules)
//!       spawn_blocking, for each rule: canonicalize as much of its `under` as exists, the rest as written
//!            the existing part of an `under` could not be read ──> TargetMatch::Unknown (for the whole answer)
//!       the workspace is `under` or inside it ──> a candidate; the one with the most path components wins
//!       ──> TargetMatch::Rule(rule) | TargetMatch::None
//!       the blocking task did not finish ──> TargetMatch::Unknown
//!
//!   resolve_dir(dir)
//!       spawn_blocking: canonicalize as much of the path as exists, the rest as written
//!       ──> the path   (what keep and unkeep store and look up; the existing part could not
//!                       be read ──> WorkspaceError::Locate)
//! ```
//!
//! # Invariants
//!
//! - The key is the canonical path: absolute, with `.` and `..` resolved and
//!   every symbolic link followed, so two spellings of one directory give one
//!   key. It must be valid UTF-8, because the key is text the store keeps; a
//!   lossy conversion could give two directories one key.
//! - Only the workspace directory itself is looked at, not its
//!   subdirectories: a marker is a file at the top of a workspace.
//! - A pattern is a file name in which `*` stands for any run of characters
//!   (`*.csproj`, `build.gradle*`); every other character matches itself.
//!   Names are compared exactly, with case.
//! - The file system is read on tokio's blocking pool, so the async side does
//!   not block; nothing is written.
//! - Two keys overlap when one path is a prefix of the other by whole path
//!   components (`/a/b` holds `/a/b/c`, and not `/a/bc`), whichever is the
//!   target. Keys are canonical already, so this reads nothing.
//! - A keep is compared with the workspace the same way, by path components,
//!   after its path is made canonical as far as it exists: a keep given
//!   through a link is the place the link leads to, as the workspace's own key
//!   is, so two spellings of one place are one. The workspace is not looked
//!   inside: what is under it, links included, is not walked. A keep path that
//!   does not exist now is not unreadable: it is compared as it is written
//!   after its existing part, so it covers nothing that exists (it is `Apart`,
//!   or `Inside` a workspace it is written under). Only a path whose existing
//!   part cannot be read (no permission, a loop of links) is `Unknown`.
//! - A target rule's `under` is read the way a keep path is: canonical as far as
//!   it exists, the rest as written, so one that does not exist matches nothing
//!   that exists (as a keep path that does not exist covers nothing). "Absent"
//!   and "failed" are not mixed: an `under` whose existing part cannot be read
//!   (no permission, a loop of links), and a look that did not finish, are
//!   [`TargetMatch::Unknown`], never `None`. What that means is not decided
//!   here: it is
//!   [`means_for`](crate::domain::cleanup::means_for)'s, which leaves the
//!   workspace alone.
//! - A place given to `keep` or `unkeep` is spelled the same way as a keep path
//!   is compared (`resolve_dir`: canonical as far as it exists, the rest as
//!   written), so what is stored and what is looked up are one spelling of one
//!   place. A place that does not exist is spelled, not refused; one whose
//!   existing part cannot be read is [`WorkspaceError::Locate`].
//!
//! # Errors
//!
//! [`WorkspaceError::Locate`]: the directory does not exist, is not a
//! directory, cannot be listed, or its path is not UTF-8; the source says
//! which. [`WorkspaceError::Key`]: the domain refused the canonical path as a
//! key.

use std::future::Future;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::app::CleanCancel;
use crate::app::ports::{Located, WorkspaceError, WorkspaceInspector, WorkspaceLocation};
use crate::domain::cleanup::{
    CancelState, Keep, KeepRelation, TargetMatch, TargetRule, WorkspaceGroup,
};
use crate::domain::ids::{RecipeName, WorkspaceKey};
use crate::domain::protected::{Entrance, HomeDir, Protection, entrance};
use crate::domain::recipe::Recipes;
use crate::domain::time::Span;
use crate::domain::worktree::Inner;

/// Locates workspaces on the local file system.
#[derive(Debug, Clone, Copy, Default)]
pub struct FsWorkspaces;

/// Why a directory is not a workspace.
#[derive(Debug, Error)]
enum LocateError {
    #[error("the current directory could not be read")]
    CurrentDir(#[source] io::Error),
    #[error("{path} could not be resolved")]
    Resolve {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{path} is not a directory")]
    NotADirectory { path: PathBuf },
    #[error("{path} could not be listed")]
    List {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{path} is not valid UTF-8")]
    NotUtf8 { path: PathBuf },
    #[error("looking at the workspace did not finish")]
    Task(#[source] tokio::task::JoinError),
}

fn locate_error(error: LocateError) -> WorkspaceError {
    WorkspaceError::Locate(Box::new(error))
}

/// Whether `name` matches `pattern`, where `*` matches any run of characters.
pub(super) fn matches(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(first) = parts.next() else {
        return pattern == name;
    };
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let middle: Vec<&str> = parts.collect();
    let Some((last, between)) = middle.split_last() else {
        return rest.is_empty();
    };
    for part in between {
        match rest.split_once(part) {
            Some((_, after)) => rest = after,
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

/// The names of the entries directly in `dir` that are not directories.
fn entry_names(dir: &Path) -> Result<Vec<String>, LocateError> {
    let list = |source| LocateError::List {
        path: dir.to_path_buf(),
        source,
    };
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in locate)"
    let entries = std::fs::read_dir(dir).map_err(list)?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(list)?;
        let kind = entry.file_type().map_err(list)?;
        // arch-lint: allow(no-sync-io) reason="is_dir of a FileType already read; no I/O"
        if kind.is_dir() {
            continue;
        }
        // A name that is not UTF-8 is still matched, as far as its UTF-8 parts go.
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    Ok(names)
}

/// Resolves `dir` and checks it is a directory. Blocks.
fn resolve(dir: Option<PathBuf>) -> Result<PathBuf, LocateError> {
    let dir = match dir {
        Some(dir) => dir,
        None => std::env::current_dir().map_err(LocateError::CurrentDir)?,
    };
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in locate)"
    let canonical = std::fs::canonicalize(&dir).map_err(|source| LocateError::Resolve {
        path: dir.clone(),
        source,
    })?;
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in locate)"
    let metadata = std::fs::metadata(&canonical).map_err(|source| LocateError::Resolve {
        path: canonical.clone(),
        source,
    })?;
    // arch-lint: allow(no-sync-io) reason="is_dir of Metadata already read; no I/O"
    if metadata.is_dir() {
        Ok(canonical)
    } else {
        Err(LocateError::NotADirectory { path: canonical })
    }
}

/// The key of a path that is already canonical: its text, which must be valid
/// UTF-8. The one place a canonical path becomes a key.
fn key_of_canonical(canonical: &Path) -> Result<WorkspaceKey, WorkspaceError> {
    let Some(text) = canonical.to_str() else {
        return Err(locate_error(LocateError::NotUtf8 {
            path: canonical.to_path_buf(),
        }));
    };
    Ok(WorkspaceKey::new(text)?)
}

/// The key of the directory at `path`, made the way [`WorkspaceInspector::locate`]
/// makes one: canonical (every link followed), as valid UTF-8 text. Blocks.
///
/// # Errors
///
/// [`WorkspaceError::Locate`] when the path cannot be resolved or is not valid
/// UTF-8; [`WorkspaceError::Key`] when the domain refuses it.
pub(super) fn key_of(path: &Path) -> Result<WorkspaceKey, WorkspaceError> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the worktrees adapter)"
    let canonical = std::fs::canonicalize(path).map_err(|source| {
        locate_error(LocateError::Resolve {
            path: path.to_path_buf(),
            source,
        })
    })?;
    key_of_canonical(&canonical)
}

type Patterns = Vec<(RecipeName, Vec<String>)>;

/// Everything `locate` does, on the blocking pool.
fn inspect(dir: Option<PathBuf>, recipes: &Patterns) -> Result<Located, WorkspaceError> {
    let canonical = resolve(dir).map_err(locate_error)?;
    let key = key_of_canonical(&canonical)?;
    let names = entry_names(&canonical).map_err(locate_error)?;
    let detected = recipes
        .iter()
        .filter(|(_, patterns)| {
            patterns
                .iter()
                .any(|pattern| names.iter().any(|name| matches(pattern, name)))
        })
        .map(|(name, _)| name.clone())
        .collect();
    Ok(Located {
        key,
        location: WorkspaceLocation::new(canonical),
        detected,
    })
}

impl WorkspaceInspector for FsWorkspaces {
    fn locate(
        &self,
        dir: Option<&Path>,
        recipes: &Recipes,
    ) -> impl Future<Output = Result<Located, WorkspaceError>> + Send {
        let dir = dir.map(Path::to_path_buf);
        let patterns: Patterns = recipes
            .iter()
            .map(|recipe| (recipe.name().clone(), recipe.detect().to_vec()))
            .collect();
        async move {
            tokio::task::spawn_blocking(move || inspect(dir, &patterns))
                .await
                .map_err(|error| locate_error(LocateError::Task(error)))?
        }
    }

    fn overlapping(
        &self,
        target: &WorkspaceKey,
        known: &[WorkspaceKey],
    ) -> impl Future<Output = WorkspaceGroup> + Send {
        std::future::ready(group_of(target, known))
    }

    fn keep_relation(
        &self,
        workspace: &WorkspaceKey,
        keeps: &[Keep],
    ) -> impl Future<Output = Vec<KeepRelation>> + Send {
        let workspace = PathBuf::from(workspace.as_str());
        let paths: Vec<PathBuf> = keeps
            .iter()
            .map(|keep| PathBuf::from(keep.path().as_str()))
            .collect();
        async move {
            if paths.is_empty() {
                return Vec::new();
            }
            let count = paths.len();
            let relations = tokio::task::spawn_blocking(move || {
                paths
                    .iter()
                    .map(|keep| keep_relation_of(&workspace, keep))
                    .collect::<Vec<_>>()
            })
            .await;
            // A task that did not finish answers nothing, and nothing is
            // Unknown, which keeps the workspace.
            relations.unwrap_or_else(|_| vec![KeepRelation::Unknown; count])
        }
    }

    fn target_match(
        &self,
        workspace: &WorkspaceKey,
        rules: &[TargetRule],
    ) -> impl Future<Output = TargetMatch> + Send {
        let workspace = PathBuf::from(workspace.as_str());
        let rules = rules.to_vec();
        async move {
            if rules.is_empty() {
                return TargetMatch::None;
            }
            let matched =
                tokio::task::spawn_blocking(move || deepest_rule(&workspace, rules)).await;
            // A task that did not finish answers nothing, and nothing is not
            // "no rule holds it": it could not be told, which is the domain's
            // to give a meaning (rule AR-014).
            matched.unwrap_or(TargetMatch::Unknown)
        }
    }

    fn inside(
        &self,
        outer: &WorkspaceKey,
        candidates: &[WorkspaceKey],
    ) -> impl Future<Output = Vec<WorkspaceKey>> + Send {
        std::future::ready(inside_of(outer, candidates))
    }

    fn holds_work_tree(
        &self,
        root: &WorkspaceKey,
        limit: Span,
        cancel: &CleanCancel,
    ) -> impl Future<Output = Inner> + Send {
        let root = PathBuf::from(root.as_str());
        let limit = Duration::from_micros(limit.as_micros());
        let cancel = cancel.clone();
        async move {
            // A walk that did not finish answers nothing, and nothing is not
            // "no work tree inside".
            tokio::task::spawn_blocking(move || work_trees_below(&root, limit, &cancel))
                .await
                .unwrap_or(Inner::Unknown)
        }
    }

    fn resolve_dir(
        &self,
        dir: &Path,
    ) -> impl Future<Output = Result<PathBuf, WorkspaceError>> + Send {
        let dir = dir.to_path_buf();
        async move {
            tokio::task::spawn_blocking(move || {
                resolved(&dir)
                    .map_err(|source| locate_error(LocateError::Resolve { path: dir, source }))
            })
            .await
            .map_err(|error| locate_error(LocateError::Task(error)))?
        }
    }
}

/// How the keep at `keep` stands to the workspace at `workspace` (a canonical
/// path, as a key is). Blocks. The adapter of the ledger's roots answers the
/// same question for a root with it.
pub(super) fn keep_relation_of(workspace: &Path, keep: &Path) -> KeepRelation {
    match resolved(keep) {
        Err(_) => KeepRelation::Unknown,
        Ok(keep) if workspace.starts_with(&keep) => KeepRelation::Covers,
        Ok(keep) if keep.starts_with(workspace) => KeepRelation::Inside,
        Ok(_) => KeepRelation::Apart,
    }
}

/// The rule among `rules` whose directory is `workspace` or contains it, and
/// the deepest one (the most path components) when several do. A directory is
/// made canonical as far as it exists, as a keep is; one that does not exist
/// holds nothing, and one that cannot be read cannot be compared, so the answer
/// is [`TargetMatch::Unknown`] (not a guess from how it is written: it may lead
/// to a place that holds the workspace). Blocks.
fn deepest_rule(workspace: &Path, rules: Vec<TargetRule>) -> TargetMatch {
    let mut best: Option<(usize, TargetRule)> = None;
    for rule in rules {
        let Ok(under) = resolved(Path::new(rule.under.as_str())) else {
            return TargetMatch::Unknown;
        };
        if !workspace.starts_with(&under) {
            continue;
        }
        let depth = under.components().count();
        if best.as_ref().is_none_or(|(deepest, _)| depth > *deepest) {
            best = Some((depth, rule));
        }
    }
    best.map_or(TargetMatch::None, |(_, rule)| TargetMatch::Rule(rule))
}

/// Whether the error says the path is not there (or something on the way to it
/// is not a directory): what does not exist is not unreadable.
pub(super) fn is_absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// `path` with as much of it as exists made canonical (every link followed),
/// and the rest, which does not exist, put after it as it is written (a `..`
/// there takes away the name before it). Blocks.
///
/// # Errors
///
/// What the file system said when the part that should exist could not be
/// read (not that it is missing), or when no part of the path exists.
pub(super) fn resolved(path: &Path) -> io::Result<PathBuf> {
    let mut below = Vec::new();
    let mut at = path;
    loop {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in keep_relation and resolve_dir)"
        match std::fs::canonicalize(at) {
            Ok(mut real) => {
                for part in below.iter().rev() {
                    match part {
                        Component::ParentDir => {
                            real.pop();
                        }
                        Component::Normal(name) => real.push(name),
                        Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
                    }
                }
                return Ok(real);
            }
            Err(error) if is_absent(&error) => {
                let (Some(parent), Some(last)) = (at.parent(), at.components().next_back()) else {
                    return Err(error);
                };
                below.push(last);
                at = parent;
            }
            Err(error) => return Err(error),
        }
    }
}

/// The protection with its home made canonical, the way the paths of a walk
/// are, so that a home reached through a link compares with them. A home that
/// cannot be made canonical cannot be compared with anything: it is not known.
/// Every walk of the disk asks the domain's
/// [`entrance`](crate::domain::protected::entrance) with this. Blocks.
pub(super) fn canonical_protection(protection: &Protection) -> Protection {
    let Protection::InHome(home) = protection else {
        return protection.clone();
    };
    let real = resolved(Path::new(home.as_str()))
        .ok()
        .and_then(|real| real.to_str().and_then(|text| HomeDir::new(text).ok()));
    real.map_or(Protection::HomeUnknown, Protection::InHome)
}

/// Whether a walk may enter `dir`: the domain's judgement
/// ([`entrance`](crate::domain::protected::entrance)), asked with a
/// protection whose home is canonical, with a line in the log for a protected
/// place. A directory that is not open is not entered. No file is touched.
pub(super) fn entrance_of(protection: &Protection, dir: &Path) -> Entrance {
    let judged = entrance(&protection.standing_of(dir));
    if let Entrance::Protected(place) = judged {
        tracing::debug!(
            dir = %dir.display(),
            %place,
            "not entering a place the operating system protects"
        );
    }
    judged
}

/// The keys among `candidates` strictly inside `outer`, by path components; no
/// file system is read.
fn inside_of(outer: &WorkspaceKey, candidates: &[WorkspaceKey]) -> Vec<WorkspaceKey> {
    let at = Path::new(outer.as_str());
    candidates
        .iter()
        .filter(|key| {
            let other = Path::new(key.as_str());
            other != at && other.starts_with(at)
        })
        .cloned()
        .collect()
}

/// How many directories below `root` have an entry named `.git`, and whether
/// every directory could be looked into. Blocks.
///
/// Every directory is walked to any depth, whatever its name. A directory
/// that has a `.git` entry (a directory, a file or a link: the name is what
/// counts) is a work tree: it is counted and not entered. The `.git` of `root`
/// itself is not counted and not entered; the rest of `root` is walked. A link
/// is not followed. A directory that cannot be read, an entry that cannot be
/// looked at, or one on another device than `root` makes the answer
/// [`Inner::Unknown`] unless a work tree was found, which is the answer then.
///
/// The walk has a `limit` of time and a `cancel`, both asked before each
/// directory: past the limit the answer is [`Inner::TimedOut`], and with the
/// cancel raised it is [`Inner::Cancelled`], whatever was found so far; neither
/// is ever "none".
fn work_trees_below(root: &Path, limit: Duration, cancel: &CleanCancel) -> Inner {
    let started = Instant::now();
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in holds_work_tree)"
    let Ok(root_meta) = std::fs::symlink_metadata(root) else {
        return Inner::Unknown;
    };
    let device = root_meta.dev();
    let mut stack = vec![(root.to_path_buf(), true)];
    let mut found: u32 = 0;
    let mut unsure = false;
    while let Some((dir, is_root)) = stack.pop() {
        if let CancelState::Raised = cancel.state() {
            return Inner::Cancelled;
        }
        if started.elapsed() >= limit {
            return Inner::TimedOut;
        }
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in holds_work_tree)"
        let Ok(entries) = std::fs::read_dir(&dir) else {
            unsure = true;
            continue;
        };
        let mut below = Vec::new();
        let mut has_git = false;
        for entry in entries {
            let Ok(entry) = entry else {
                unsure = true;
                continue;
            };
            if entry.file_name() == ".git" {
                has_git = true;
                continue;
            }
            match entry.file_type() {
                // arch-lint: allow(no-sync-io) reason="is_dir of a FileType already read; no I/O"
                Ok(kind) if kind.is_dir() => below.push(entry.path()),
                Ok(_) => {}
                Err(_) => unsure = true,
            }
        }
        if has_git && !is_root {
            found = found.saturating_add(1);
            continue;
        }
        for path in below {
            // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in holds_work_tree)"
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.dev() == device => stack.push((path, false)),
                Ok(_) | Err(_) => unsure = true,
            }
        }
    }
    if found > 0 {
        Inner::Some { count: found }
    } else if unsure {
        Inner::Unknown
    } else {
        Inner::None
    }
}

/// The target and the known workspaces that contain it or lie inside it.
/// Keys are canonical paths, compared by path components, so `/a/bc` is not
/// inside `/a/b`; no file system is read.
fn group_of(target: &WorkspaceKey, known: &[WorkspaceKey]) -> WorkspaceGroup {
    let at = Path::new(target.as_str());
    let overlapping = known.iter().filter(|key| {
        let other = Path::new(key.as_str());
        other.starts_with(at) || at.starts_with(other)
    });
    WorkspaceGroup::new(target.clone(), overlapping.cloned())
}

#[cfg(test)]
mod tests;
