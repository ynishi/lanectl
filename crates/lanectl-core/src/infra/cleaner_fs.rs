//! The cleaner port over the file system.
//!
//! ```text
//!   places(workspace, recipes, boundaries, protection)   spawn_blocking; the home of the protection
//!        made canonical:
//!        entrance(protection.standing_of(workspace)) not Open ──> not searched (the workspace is unreadable)
//!        the workspace's canonical path must be its key, and a directory; else
//!        it is not there (nothing found) or it cannot be looked at (the workspace is unreadable)
//!        a walk from the workspace down to PLACE_SEARCH_DEPTH levels:
//!             each directory: the names of the regular files directly in it ──> the recipes whose
//!                             `detect` pattern matches one: a FoundPlace { dir, recipe }
//!             each subdirectory is gone into unless it is a link, is not on the workspace's
//!             device, is `.git`, `node_modules` or an output directory a recipe names, or is a
//!             boundary: one of the Boundaries, or a work tree of its own (it directly holds a
//!             `.git`)   (Boundaries::allows of the answer for it)
//!             a directory that cannot be listed, a subdirectory that cannot be compared with the
//!             boundaries, or a name that is not a name of a place ──> unreadable
//!             a subdirectory entrance does not open is neither entered nor looked into for a
//!             `.git`: a place the operating system protects ──> passed over (out by rule);
//!             the home not known ──> unreadable
//!   inspect(workspace, place, rules, boundaries)   spawn_blocking:
//!        the place's path must be real directories all the way (a link on the way is refused)
//!        the names of the regular files directly in the place  ──> which markers stand beside a rule's directory
//!        for each rule, <workspace>/<place>/<dir> by symlink_metadata (a link at the top is never followed):
//!             not there                       ──> Absent
//!             cannot be looked at             ──> Unreadable
//!             a symbolic link, or not a directory ──> Redirected
//!             on another device than the workspace ──> Elsewhere
//!             a directory on the workspace's own device ──> Plain
//!        a Plain directory with `cachedir_tag`: CACHEDIR.TAG is a regular file that starts with
//!        `Signature: 8a477f597d28d172789f06886806bc55` ──> Valid
//!             no such file, not a regular file (a link, a directory), or another start ──> Missing
//!             it could not be looked at or read (permissions, an I/O error)              ──> Unreadable
//!        a Plain directory: does it hold a boundary: is the directory one, or does one lie
//!        below it (one of the Boundaries, or a work tree of its own)?          ──> BoundaryAnswer
//!   holds_boundary(workspace, place, boundaries, outputs)   spawn_blocking: what a tool is asked before
//!        it is given a place: the place's path must be real directories all the way; then
//!        one of the Boundaries is the place or lies below it (compared by path, nothing is
//!        walked), or a work tree of its own lies below it (a directory that directly holds a
//!        `.git`; the place's own `.git` is not counted, since a workspace is a work tree). That
//!        walk goes down PLACE_SEARCH_DEPTH levels and does not go into `.git`, `node_modules`
//!        or an output directory `outputs` names             ──> BoundaryAnswer
//!   measure(workspace, place, dir)  spawn_blocking: the same check that it is plain, then a walk that
//!                                   follows no link and adds the size of every regular file
//!   remove(workspace, place, dir)   spawn_blocking: the same check again, at the moment of removing,
//!                                   then std::fs::remove_dir_all
//!   remove_whole(removal)           spawn_blocking: the root of a WholeRemoval, whose canonical path must be its
//!                                   key and a directory (so not a link, and none on the way), and whose path has
//!                                   at least three parts (`/`, `/Users` and `/Users/me` do not); then
//!                                   std::fs::remove_dir_all of all of it
//!   list_contents(request)          spawn_blocking: the names directly in the directory a sweep empties, each
//!                                   with what it is, by descriptor and without following a link (remove_at)
//!   remove_item(item)               spawn_blocking: one entry of a sweep below its directory, by descriptor,
//!                                   no link followed and no other device crossed (remove_at, which says how)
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
//! - **A place** is a directory where a recipe's `detect` file stands, found by
//!   a walk of [`PLACE_SEARCH_DEPTH`] levels below the workspace (the
//!   workspace itself is the level 0). A place deeper than that is not found, so
//!   the output beside it is neither removed nor its time read. A marker is a
//!   regular file: a link by that name is not one, whether it leads somewhere
//!   or dangles, and the same holds for the marker that must stand beside an
//!   output directory. The walk skips `.git`, `node_modules` and every
//!   directory name a recipe's rules name (a `target` is output, not a source
//!   tree to search), whatever the level (the names `.git` and `node_modules`
//!   are `tree_names`' table, which the walk for work trees reads as well).
//!   It does not follow a link or cross a device, so a mount point inside a
//!   workspace is not searched.
//! - **A boundary** is asked about in three ways, and the answers differ on
//!   purpose (the reasoning is in the doc of [`BoundaryAnswer`]). A boundary
//!   that lanectl KNOWS (a keep, another workspace of the group) is compared
//!   with a directory by path components and nothing is walked for it; one it
//!   does not know (a work tree of its own, a directory that holds a `.git`)
//!   has to be looked for. What this adapter answers:
//!   - *For the search for places, whether the directory IS one*: the search
//!     stops AT a boundary and does not go into it, so nothing inside it is
//!     reached. A boundary is a path of the [`Boundaries`], or a work tree of
//!     its own: a subdirectory that directly holds an entry named `.git` (a
//!     linked work tree, a submodule, a nested clone), which by rule R-U1 is a
//!     work tree whether or not lanectl knows it, so the place search of the
//!     outer workspace never goes into it and never finds its output. The
//!     workspace itself holds a `.git` and is searched; only its
//!     subdirectories are asked. A directory that merely holds a boundary
//!     somewhere below it is gone into, so a keep deep in the workspace hides
//!     what is inside the kept directory and nothing beside it, and a
//!     boundary that contains the workspace (an outer one) is never the path
//!     of a directory of it.
//!   - *For an output directory, whether it HOLDS one*: the directory is a
//!     boundary, or one lies anywhere below it (a path of the [`Boundaries`]
//!     is the directory or inside it, or a directory at or below it holds a
//!     `.git`); the directory must not be removed, whatever else is in it. Telling
//!     that last one reads the directories of the output (names only, no
//!     file), about as much as measuring it does, all the way down: the
//!     output is what is about to be removed, so a work tree anywhere in it
//!     counts.
//!   - *For a directory handed to a tool, whether it HOLDS one*: one of the
//!     [`Boundaries`] is the directory or lies anywhere below it (by path, with
//!     no walk, so a keep inside an output directory or inside
//!     `node_modules` still holds), or a work tree of its own lies below it
//!     that the walk finds. The directory's own `.git` is not counted (a
//!     workspace is a work tree). The walk is the search of the source of the
//!     workspace and not of what is generated or installed: it does not go
//!     into the names of `tree_names` (`.git`, `node_modules`) or into an output
//!     directory of the recipes found, so a `.git` a package left deep in
//!     `node_modules`, or one inside a `target`, is not a work tree to go
//!     around, and it goes down [`PLACE_SEARCH_DEPTH`] levels below the
//!     directory (a work tree deeper than that is not found, as a place deeper
//!     than that is not). It reads the names of the entries of the directories
//!     it goes into and nothing else, so a tool is not kept waiting by a walk of
//!     the whole output of a build.
//!
//!   Each boundary path is first resolved once, the way `keep_relation`
//!   resolves a keep (canonical as far as it exists, the rest as written),
//!   because a keep in the settings is stored as written and may pass through
//!   a link or hold a `..`; the directory is canonical already, because the
//!   workspace's canonical path is its key and no link is followed below it.
//!   A boundary that is not an absolute path, or cannot be resolved, cannot be
//!   compared and the answer is `Unreadable`, and so is the answer for a
//!   directory whose `.git` could not be looked for. An `Unreadable` answer
//!   is what [`Boundaries::allows`] refuses; the search then does not go into
//!   the directory and says so in [`Places::unreadable`].
//!
//! # Invariants
//!
//! - It touches only `<canonical workspace>/<place>/<dir>`, where `place` is a
//!   [`PlaceDir`] (relative names, no `..`) whose every directory on the way is a
//!   real directory on the workspace's device, and `dir` is the one validated
//!   name of an [`ArtifactDir`] (no separator, not `.` or `..`). It never
//!   removes the workspace itself, anything beside the directory, or a marker.
//! - Looking at the top of the path is always by `symlink_metadata`, which
//!   does not follow a link, and the top must be a directory and not a link.
//! - `remove` looks again immediately before it deletes: the path must still be
//!   a real directory on the workspace's own device, directly in the place. A
//!   directory that was swapped for a link since it was inspected is refused,
//!   with nothing removed. It does not look at boundaries again: a directory
//!   that holds one was not selected, and a boundary made in between is
//!   caught by the keeps read again before the removal starts.
//! - `std::fs::remove_dir_all` does not follow symbolic links inside what it
//!   removes: a link is unlinked, never entered, so a link in a build
//!   directory to a large directory elsewhere removes the link and nothing
//!   behind it. The standard library does this without a window between
//!   looking and deleting on the platforms lanectl runs on.
//! - `remove_whole` removes a root and all of it, which is why it is given an
//!   allowance and not a path ([`WholeRemoval`]), and why it looks again before it
//!   deletes: the root must still be a directory whose canonical path is its key
//!   (a link swapped in since is refused, with nothing removed), and a path of
//!   fewer than three parts is refused whatever the allowance says, as the second
//!   guard beside the places the decision keeps a copy from. It does not look
//!   inside: whether another work tree, a keep or a process is there was the
//!   decision's, under the hold.
//! - `measure` walks without following a link and adds the size of regular
//!   files only, so a link to a big file outside adds nothing.
//! - What a walk could not read is in [`Places::unreadable`]: it is never
//!   taken for a directory with no recipe in it.
//! - The search for places does not enter a place the operating system
//!   protects (`Desktop`, `Documents`, and the others the domain's
//!   [`entrance`](crate::domain::protected::entrance) names), the workspace
//!   itself included: it asks before it enters or looks into a directory, and
//!   keeps no list of names of its own. A protected place below the workspace
//!   is out of the search by rule, as a boundary is: it is passed over and is
//!   not in [`Places::unreadable`], which is kept for what could not be told
//!   (a directory below the workspace when the home is not known), so a
//!   protected folder in a workspace does not keep the workspace for ever. A
//!   workspace that is itself, or lies in, a protected place (or any workspace
//!   when the home is not known) is not searched at all and its search is
//!   unreadable, so the time of its output is not read and it is kept for its
//!   unknown activity; that answer is the workspace's own and does not touch
//!   the discovery the sweeps look at. The other walks here (`inspect`, `holds_boundary`, `measure`,
//!   `remove`) go only below a place this search found, and a place is never
//!   found in or below a protected one.
//! - The file system is read and written on tokio's blocking pool, so the
//!   async side does not block. A removal that has started is not stopped by
//!   dropping the future that awaits it.
//!
//! # Errors
//!
//! [`CleanerError::Changed`]: the workspace, the place or the directory is not
//! what a rule may name, and nothing was removed; the source says what it is.
//! [`CleanerError::Refused`]: the root of a work copy has fewer than three parts,
//! and nothing was removed.
//! [`CleanerError::Measure`] and [`CleanerError::Remove`]: the walk or the
//! deletion failed (permissions, a file in use), and the source says where; a
//! removal may then be partial. `places` and `inspect` do not fail.

use std::io::{self, Read as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

use super::remove_at;
use super::tree_names::{NEVER_ENTERED, WORK_TREE_MARK};
use super::workspace_fs::{canonical_protection, entrance_of, matches};
use crate::app::ports::{Cleaner, CleanerError};
use crate::domain::cleanup::{
    ArtifactCandidate, ArtifactDir, ArtifactRule, Boundaries, BoundaryAnswer, DirState,
    EntryRefusal, Form, FoundPlace, ItemOutcome, ListRequest, ListedName, MarkerState, Passage,
    PlaceDir, PlaceRecipe, Places, PlainDir, RemovalFailure, RemovalItem, TagState,
};
use crate::domain::holding::WholeRemoval;
use crate::domain::ids::{RecipeName, WorkspaceKey};
use crate::domain::protected::{Entrance, Protection};

/// Looks at and removes the output directories of workspaces on the local file
/// system.
#[derive(Debug, Clone, Copy, Default)]
pub struct FsCleaner;

/// What the first line of a valid `CACHEDIR.TAG` says.
const TAG_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// The file a directory holds to say it is a cache.
const TAG_FILE: &str = "CACHEDIR.TAG";

/// How many levels below the workspace the search for places goes: `0` is the
/// workspace itself, so with `4` a marker file at `a/b/c/d/Cargo.toml` is found
/// and one at `a/b/c/d/e/Cargo.toml` is not.
///
/// A monorepo keeps its projects a few directories down (`services/api`,
/// `modules/a/b`), and a deeper search reads more directories of a source tree
/// for every run and for every workspace under the roots. It is a limit of the
/// adapter and not a setting.
pub const PLACE_SEARCH_DEPTH: usize = 4;

/// Why a path is not one a rule may name.
#[derive(Debug, Error)]
pub(super) enum Refusal {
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
    #[error(
        "{path} has fewer than three parts, and a directory so near the top is not removed whole"
    )]
    TooShallow { path: PathBuf },
    #[error("the blocking work did not finish")]
    Task(#[source] tokio::task::JoinError),
}

/// How many parts the path of a root has at least for a work copy to be
/// removed whole there (`/Users/me/work` has three, `/Users/me` has two): the
/// second guard of the removal, beside the places the decision keeps a copy
/// from (the home, lanectl's settings and state).
const WHOLE_REMOVAL_MIN_PARTS: usize = 3;

/// Whether `path` has at least [`WHOLE_REMOVAL_MIN_PARTS`] parts (the root `/`
/// is not a part).
pub(super) fn deep_enough(path: &Path) -> bool {
    path.components()
        .filter(|part| matches!(part, Component::Normal(_)))
        .count()
        >= WHOLE_REMOVAL_MIN_PARTS
}

/// The workspace as it is now.
#[derive(Debug)]
pub(super) struct Root {
    pub(super) path: PathBuf,
    pub(super) device: u64,
}

/// What looking at the workspace found.
pub(super) enum Rooted {
    Ready(Root),
    /// It is not there.
    Gone,
    /// It is there but is not what its key says, or cannot be looked at.
    Unusable(Refusal),
}

/// The workspace by its key. Blocks.
pub(super) fn root_of(workspace: &WorkspaceKey) -> Rooted {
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

/// Where a place is.
pub(super) enum PlaceAt {
    /// The directory of the place, every directory on the way a real one.
    At(PathBuf),
    /// Something on the way is not there.
    Gone,
}

/// The directory of `place` in the workspace `root`, looking at each name on
/// the way by `symlink_metadata` so that no link is followed. Blocks.
pub(super) fn place_path(root: &Root, place: &PlaceDir) -> Result<PlaceAt, Refusal> {
    let mut path = root.path.clone();
    if place.is_root() {
        return Ok(PlaceAt::At(path));
    }
    for name in place.as_str().split('/') {
        path.push(name);
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(PlaceAt::Gone),
            Err(source) => return Err(Refusal::Look { path, source }),
        };
        // arch-lint: allow(no-sync-io) reason="is_dir of Metadata already read; no I/O"
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(Refusal::NotPlain { path });
        }
        if meta.dev() != root.device {
            return Err(Refusal::OtherDevice { path });
        }
    }
    Ok(PlaceAt::At(path))
}

/// What `path`, a name directly in a place, is. Blocks. The top of the path is
/// not followed if it is a link.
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

/// The state of the `CACHEDIR.TAG` of `dir`: [`TagState::Valid`] for a regular
/// file, not a link, that starts with the signature; [`TagState::Missing`]
/// when there is no such file, when it is not a regular file, or when it
/// starts otherwise (a short file included); [`TagState::Unreadable`] when it
/// could not be looked at or read, which is not the same as there being no
/// tag (rule AR-014). Blocks.
fn tag_of(dir: &Path) -> TagState {
    let path = dir.join(TAG_FILE);
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return TagState::Missing,
        Err(_) => return TagState::Unreadable,
    };
    if !meta.file_type().is_file() {
        return TagState::Missing;
    }
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    let mut file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return TagState::Missing,
        Err(_) => return TagState::Unreadable,
    };
    let mut start = vec![0_u8; TAG_SIGNATURE.len()];
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    match file.read_exact(&mut start) {
        Ok(()) if start == TAG_SIGNATURE => TagState::Valid,
        Ok(()) => TagState::Missing,
        // A file shorter than the signature cannot start with it.
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => TagState::Missing,
        Err(_) => TagState::Unreadable,
    }
}

/// The names of the regular files directly in `dir`. A link by a name is not
/// one, so it is not followed and not a marker; a directory and anything else
/// that is not a file are not either. Blocks. A directory that cannot be
/// listed has none (`None`).
fn file_names(dir: &Path) -> Option<Vec<String>> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    let entries = std::fs::read_dir(dir).ok()?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.ok()?;
        let kind = entry.file_type().ok()?;
        // arch-lint: allow(no-sync-io) reason="is_file of a FileType already read; no I/O"
        if kind.is_file() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    Some(names)
}

/// The boundaries spelled as the file system resolves them, the way
/// [`keep_relation`](crate::app::ports::WorkspaceInspector::keep_relation)
/// resolves a keep (canonical as far as it exists, the rest as written), so
/// that a keep written through a link or with a `..` is compared with the
/// canonical directories of the workspace and not missed. `None` for one that
/// is not absolute or could not be resolved: it cannot be compared. Blocks.
fn resolve_boundaries(boundaries: &Boundaries) -> Vec<Option<PathBuf>> {
    boundaries
        .paths()
        .map(|raw| {
            let path = Path::new(raw);
            if !path.is_absolute() {
                return None;
            }
            super::workspace_fs::resolved(path).ok()
        })
        .collect()
}

/// Whether one of the `boundaries` is `path` or lies below it, by path
/// components. Reads nothing.
fn boundary_in(path: &Path, boundaries: &[Option<PathBuf>]) -> BoundaryAnswer {
    boundary_where(boundaries, |boundary| boundary.starts_with(path))
}

/// Whether `path` is one of the `boundaries`. A directory that only holds one
/// somewhere below it is not; a boundary that contains the workspace (an outer
/// workspace) is never the path of a directory of it. Reads nothing.
fn boundary_at(path: &Path, boundaries: &[Option<PathBuf>]) -> BoundaryAnswer {
    boundary_where(boundaries, |boundary| path == boundary)
}

/// The answer for two questions put together: [`BoundaryAnswer::Holds`] when
/// either says so, else [`BoundaryAnswer::Unreadable`] when either could not
/// tell, else [`BoundaryAnswer::Free`].
fn either(first: BoundaryAnswer, second: BoundaryAnswer) -> BoundaryAnswer {
    match (first, second) {
        (BoundaryAnswer::Holds, _) | (_, BoundaryAnswer::Holds) => BoundaryAnswer::Holds,
        (BoundaryAnswer::Unreadable, _) | (_, BoundaryAnswer::Unreadable) => {
            BoundaryAnswer::Unreadable
        }
        (BoundaryAnswer::Free, BoundaryAnswer::Free) => BoundaryAnswer::Free,
    }
}

/// Whether `dir` directly holds an entry called [`WORK_TREE_MARK`], of
/// whatever kind: it is a work tree of its own (rule R-U1), known to lanectl
/// or not. [`BoundaryAnswer::Unreadable`] when that could not be looked for.
/// Blocks.
fn is_work_tree_root(dir: &Path) -> BoundaryAnswer {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in places)"
    match std::fs::symlink_metadata(dir.join(WORK_TREE_MARK)) {
        Ok(_) => BoundaryAnswer::Holds,
        Err(error) if error.kind() == io::ErrorKind::NotFound => BoundaryAnswer::Free,
        Err(_) => BoundaryAnswer::Unreadable,
    }
}

/// Whether a work tree root (see [`is_work_tree_root`]) is `top` or lies
/// anywhere below it. Looks at the names of the entries of each real directory
/// below `top`, follows no link, and stops at the first one it finds. A
/// directory that is gone since it was listed has no entry to hold one; one
/// that could not be listed makes the answer [`BoundaryAnswer::Unreadable`]
/// unless another is found. Blocks.
fn work_tree_in(top: &Path) -> BoundaryAnswer {
    work_tree_search(
        top,
        &Walk {
            own: OwnMark::Counts,
            skip: &[],
            depth: None,
        },
    )
}

/// Whether `top`'s own entry called [`WORK_TREE_MARK`] counts as a work tree
/// root found by [`work_tree_search`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum OwnMark {
    /// It does: the output directory that holds one is one.
    Counts,
    /// It does not: the directory of a work tree, which is a work tree itself,
    /// holds one only if another lies below it.
    Ignored,
}

/// How far [`work_tree_search`] goes.
struct Walk<'a> {
    /// Whether the entry `top` holds itself counts.
    own: OwnMark,
    /// The names of the directories it does not go into, at any level. An
    /// entry called [`WORK_TREE_MARK`] is looked for in each directory it does
    /// read, so the name of a directory it skips is not looked for inside it.
    skip: &'a [&'a str],
    /// How many levels below `top` it reads (`top` is the level 0), or all of
    /// them.
    depth: Option<usize>,
}

/// [`work_tree_in`], with the entry `top` holds itself counted or not, the
/// names of directories not gone into, and a limit of levels.
fn work_tree_search(top: &Path, walk: &Walk<'_>) -> BoundaryAnswer {
    let mut unreadable = false;
    let mut pending = vec![(top.to_path_buf(), 0_usize)];
    while let Some((dir, level)) = pending.pop() {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in inspect)"
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                unreadable = true;
                continue;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                unreadable = true;
                break;
            };
            if entry.file_name() == WORK_TREE_MARK {
                if dir == top && walk.own == OwnMark::Ignored {
                    continue;
                }
                return BoundaryAnswer::Holds;
            }
            let goes_deeper = walk.depth.is_none_or(|depth| level < depth);
            let skipped = entry
                .file_name()
                .to_str()
                .is_some_and(|name| walk.skip.contains(&name));
            match entry.file_type() {
                // arch-lint: allow(no-sync-io) reason="is_dir of a FileType already read; no I/O"
                Ok(kind) if kind.is_dir() => {
                    if goes_deeper && !skipped {
                        pending.push((entry.path(), level + 1));
                    }
                }
                Ok(_) => {}
                Err(_) => unreadable = true,
            }
        }
    }
    if unreadable {
        BoundaryAnswer::Unreadable
    } else {
        BoundaryAnswer::Free
    }
}

/// What a tool is asked of a directory it would be given: whether one of the
/// `boundaries` is the directory or lies below it (by path, nothing is
/// walked), or a work tree of its own lies below it. The `.git` the directory
/// holds itself is not counted: the workspace is a work tree. The search for a
/// work tree of its own does not go into `skip` (the names no walk goes into,
/// and the output directories of the recipes found) and goes down
/// [`PLACE_SEARCH_DEPTH`] levels, as the search for places does. Blocks.
fn boundary_for_tool(path: &Path, boundaries: &[Option<PathBuf>], skip: &[&str]) -> BoundaryAnswer {
    match boundary_in(path, boundaries) {
        BoundaryAnswer::Holds => BoundaryAnswer::Holds,
        known => either(
            known,
            work_tree_search(
                path,
                &Walk {
                    own: OwnMark::Ignored,
                    skip,
                    depth: Some(PLACE_SEARCH_DEPTH),
                },
            ),
        ),
    }
}

/// The names a walk of the source of a workspace does not go into: the ones no
/// walk goes into ([`NEVER_ENTERED`]) and the output directories `outputs`
/// names.
fn never_entered_with(outputs: &[ArtifactDir]) -> Vec<&str> {
    NEVER_ENTERED
        .into_iter()
        .chain(outputs.iter().map(ArtifactDir::as_str))
        .collect()
}

/// Everything `holds_boundary` does. Blocks.
fn holds_boundary_blocking(
    workspace: &WorkspaceKey,
    place: &PlaceDir,
    boundaries: &Boundaries,
    outputs: &[ArtifactDir],
) -> BoundaryAnswer {
    let root = match root_of(workspace) {
        Rooted::Ready(root) => root,
        // What is not there holds nothing, and a tool for it has nothing to
        // do; but a workspace that cannot be looked at may hold anything.
        Rooted::Gone => return BoundaryAnswer::Free,
        Rooted::Unusable(refusal) => {
            tracing::warn!(%refusal, "a workspace cannot be looked at for a tool");
            return BoundaryAnswer::Unreadable;
        }
    };
    let here = match place_path(&root, place) {
        Ok(PlaceAt::At(here)) => here,
        Ok(PlaceAt::Gone) => return BoundaryAnswer::Free,
        Err(refusal) => {
            tracing::warn!(%refusal, "a place of a workspace cannot be looked at for a tool");
            return BoundaryAnswer::Unreadable;
        }
    };
    boundary_for_tool(
        &here,
        &resolve_boundaries(boundaries),
        &never_entered_with(outputs),
    )
}

/// What the search for places asks of a subdirectory: whether it IS a
/// boundary, one of the `boundaries` or a work tree of its own. Blocks.
fn boundary_for_search(path: &Path, boundaries: &[Option<PathBuf>]) -> BoundaryAnswer {
    match boundary_at(path, boundaries) {
        BoundaryAnswer::Holds => BoundaryAnswer::Holds,
        known => either(known, is_work_tree_root(path)),
    }
}

/// What an output directory is asked: whether it HOLDS a boundary, one of the
/// `boundaries` or a work tree of its own, at or below it. Blocks.
fn boundary_for_output(path: &Path, boundaries: &[Option<PathBuf>]) -> BoundaryAnswer {
    match boundary_in(path, boundaries) {
        BoundaryAnswer::Holds => BoundaryAnswer::Holds,
        known => either(known, work_tree_in(path)),
    }
}

/// [`BoundaryAnswer::Holds`] when `touches` is true of one of the boundaries,
/// [`BoundaryAnswer::Unreadable`] when one cannot be compared (it is not an
/// absolute path, or could not be resolved), and [`BoundaryAnswer::Free`]
/// otherwise.
fn boundary_where(
    boundaries: &[Option<PathBuf>],
    touches: impl Fn(&Path) -> bool,
) -> BoundaryAnswer {
    for boundary in boundaries {
        let Some(boundary) = boundary else {
            return BoundaryAnswer::Unreadable;
        };
        if touches(boundary) {
            return BoundaryAnswer::Holds;
        }
    }
    BoundaryAnswer::Free
}

/// A candidate that says nothing could be learned of the rule's directory but
/// that `state` (it is not there, or it could not be looked at): a directory
/// that is not plain has no marker, tag or boundary to tell of.
fn blind(recipe: &RecipeName, rule: &ArtifactRule, state: DirState) -> ArtifactCandidate {
    ArtifactCandidate {
        rule: (recipe.clone(), rule.dir().clone()),
        state,
    }
}

/// Everything `inspect` does. Blocks.
fn inspect_blocking(
    workspace: &WorkspaceKey,
    place: &PlaceDir,
    rules: &[(RecipeName, ArtifactRule)],
    boundaries: &Boundaries,
) -> Vec<ArtifactCandidate> {
    let root = match root_of(workspace) {
        Rooted::Ready(root) => root,
        Rooted::Gone => return all_of(rules, DirState::Absent),
        Rooted::Unusable(refusal) => {
            tracing::warn!(%refusal, "a workspace cannot be looked at for cleaning");
            return all_of(rules, DirState::Unreadable);
        }
    };
    let here = match place_path(&root, place) {
        Ok(PlaceAt::At(here)) => here,
        Ok(PlaceAt::Gone) => return all_of(rules, DirState::Absent),
        Err(refusal) => {
            tracing::warn!(%refusal, "a place of a workspace cannot be looked at for cleaning");
            return all_of(rules, DirState::Unreadable);
        }
    };
    let Some(names) = file_names(&here) else {
        return all_of(rules, DirState::Unreadable);
    };
    let boundaries = resolve_boundaries(boundaries);
    rules
        .iter()
        .map(|(recipe, rule)| {
            let path = here.join(rule.dir().as_str());
            let state = match form_of(&root, &path) {
                Form::Plain => {
                    let marker = if rule
                        .beside()
                        .iter()
                        .any(|pattern| names.iter().any(|name| matches(pattern, name)))
                    {
                        MarkerState::Found
                    } else {
                        MarkerState::Missing
                    };
                    let tag = if rule.cachedir_tag() {
                        tag_of(&path)
                    } else {
                        TagState::NotAsked
                    };
                    DirState::Plain(PlainDir {
                        marker,
                        tag,
                        boundary: boundary_for_output(&path, &boundaries),
                    })
                }
                Form::Redirected => DirState::Redirected,
                Form::Elsewhere => DirState::Elsewhere,
                Form::Absent => DirState::Absent,
                Form::Unreadable => DirState::Unreadable,
            };
            blind(recipe, rule, state)
        })
        .collect()
}

fn all_of(rules: &[(RecipeName, ArtifactRule)], state: DirState) -> Vec<ArtifactCandidate> {
    rules
        .iter()
        .map(|(recipe, rule)| blind(recipe, rule, state))
        .collect()
}

/// Everything `places` does. Blocks.
fn places_blocking(
    workspace: &WorkspaceKey,
    recipes: &[PlaceRecipe],
    boundaries: &Boundaries,
    protection: &Protection,
) -> Places {
    let not_searched = || Places {
        found: Vec::new(),
        unreadable: vec![PlaceDir::root()],
    };
    let protection = canonical_protection(protection);
    // The workspace itself is a directory the search enters: one that is, or
    // lies in, a protected place is not searched at all.
    if entrance_of(&protection, Path::new(workspace.as_str())) != Entrance::Open {
        return not_searched();
    }
    let root = match root_of(workspace) {
        Rooted::Ready(root) => root,
        // A workspace that is not there has no place in it.
        Rooted::Gone => return Places::default(),
        Rooted::Unusable(refusal) => {
            tracing::warn!(%refusal, "a workspace cannot be searched for places");
            return not_searched();
        }
    };
    let never_entered: Vec<&str> = NEVER_ENTERED
        .into_iter()
        .chain(
            recipes
                .iter()
                .flat_map(|recipe| recipe.rules())
                .map(|rule| rule.dir().as_str()),
        )
        .collect();
    let boundaries = resolve_boundaries(boundaries);
    let mut places = Places::default();
    let mut pending = vec![(PlaceDir::root(), root.path.clone(), 0_usize)];
    while let Some((place, path, level)) = pending.pop() {
        search_one(
            &root,
            &Search {
                recipes,
                boundaries: &boundaries,
                never_entered: &never_entered,
                protection: &protection,
            },
            (&place, &path, level),
            &mut places,
            &mut pending,
        );
    }
    places
}

/// What does not change in a search of one workspace.
struct Search<'a> {
    recipes: &'a [PlaceRecipe],
    /// The boundaries as resolved ([`resolve_boundaries`]).
    boundaries: &'a [Option<PathBuf>],
    never_entered: &'a [&'a str],
    /// The places not entered, with the home canonical.
    protection: &'a Protection,
}

/// Looks at one directory of the search: which recipes' marker files stand in
/// it, and which of its subdirectories the search goes into next. Blocks.
fn search_one(
    root: &Root,
    search: &Search<'_>,
    (place, path, level): (&PlaceDir, &Path, usize),
    places: &mut Places,
    pending: &mut Vec<(PlaceDir, PathBuf, usize)>,
) {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in places)"
    let Ok(listing) = std::fs::read_dir(path) else {
        places.unreadable.push(place.clone());
        return;
    };
    let mut files: Vec<String> = Vec::new();
    let mut subdirs: Vec<(String, PathBuf)> = Vec::new();
    let mut complete = true;
    for entry in listing {
        let Ok(entry) = entry else {
            complete = false;
            continue;
        };
        let Ok(kind) = entry.file_type() else {
            complete = false;
            continue;
        };
        let name = entry.file_name();
        // Only a regular file can be a marker: a link by that name is not
        // followed, so one that dangles or leads elsewhere is not one.
        // arch-lint: allow(no-sync-io) reason="is_dir and is_file of a FileType already read; no I/O"
        let (is_dir, is_regular) = (kind.is_dir(), kind.is_file());
        if is_dir {
            match name.to_str() {
                Some(text) => subdirs.push((text.to_owned(), entry.path())),
                // A name that is not text cannot be a place.
                None => complete = false,
            }
        } else if is_regular {
            files.push(name.to_string_lossy().into_owned());
        }
    }
    if !complete {
        places.unreadable.push(place.clone());
    }
    for recipe in search.recipes {
        let found = recipe
            .detect
            .iter()
            .any(|pattern| files.iter().any(|name| matches(pattern, name)));
        if found {
            places.found.push(FoundPlace {
                dir: place.clone(),
                recipe: recipe.clone(),
            });
        }
    }
    if level >= PLACE_SEARCH_DEPTH {
        return;
    }
    subdirs.sort();
    let mut next = Vec::new();
    for (name, child_path) in subdirs {
        if search.never_entered.contains(&name.as_str()) {
            continue;
        }
        let Ok(child) = place.child(&name) else {
            places.unreadable.push(place.clone());
            continue;
        };
        // A place the operating system protects is not entered, nor looked
        // into for a `.git`: it is out of every search by rule, as a boundary
        // is, so it is passed over and not called unreadable. Only a place
        // whose standing cannot be told (the home not known) is unreadable.
        match entrance_of(search.protection, &child_path) {
            Entrance::Open => {}
            Entrance::Protected(_) => continue,
            Entrance::HomeUnknown => {
                places.unreadable.push(child);
                continue;
            }
        }
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in places)"
        match std::fs::symlink_metadata(&child_path) {
            Ok(meta) if meta.dev() != root.device => continue,
            Ok(_) => {}
            Err(_) => {
                places.unreadable.push(child);
                continue;
            }
        }
        let answer = boundary_for_search(&child_path, search.boundaries);
        match Boundaries::allows(answer) {
            Passage::Allowed => next.push((child, child_path, level + 1)),
            // The search stops at a boundary, which is found: nothing is
            // missing from the report. A directory that could not be compared
            // with the boundaries may be one, so it is not searched and it is
            // said that it could not be read.
            Passage::HoldsBoundary => {
                if answer == BoundaryAnswer::Unreadable {
                    places.unreadable.push(child);
                }
            }
        }
    }
    // The next one popped is the first by name.
    pending.extend(next.into_iter().rev());
}

/// `<workspace>/<place>/<dir>` when it is, at this moment, a real directory
/// directly in the place on the workspace's own device. Blocks.
fn plain_dir(
    workspace: &WorkspaceKey,
    place: &PlaceDir,
    dir: &ArtifactDir,
) -> Result<PathBuf, Refusal> {
    let root = match root_of(workspace) {
        Rooted::Ready(root) => root,
        Rooted::Gone => {
            return Err(Refusal::NotADirectory {
                path: PathBuf::from(workspace.as_str()),
            });
        }
        Rooted::Unusable(refusal) => return Err(refusal),
    };
    let here = match place_path(&root, place)? {
        PlaceAt::At(here) => here,
        PlaceAt::Gone => {
            return Err(Refusal::NotADirectory {
                path: root.path.join(place.as_str()),
            });
        }
    };
    let path = here.join(dir.as_str());
    if path.parent() != Some(here.as_path()) {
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

fn measure_blocking(
    workspace: &WorkspaceKey,
    place: &PlaceDir,
    dir: &ArtifactDir,
) -> Result<u64, CleanerError> {
    let path = plain_dir(workspace, place, dir)
        .map_err(|refusal| CleanerError::Changed(Box::new(refusal)))?;
    size_below(&path).map_err(|error| CleanerError::Measure(Box::new(error)))
}

fn remove_blocking(
    workspace: &WorkspaceKey,
    place: &PlaceDir,
    dir: &ArtifactDir,
) -> Result<(), CleanerError> {
    let path = plain_dir(workspace, place, dir)
        .map_err(|refusal| CleanerError::Changed(Box::new(refusal)))?;
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in remove)"
    std::fs::remove_dir_all(&path).map_err(|error| CleanerError::Remove(Box::new(error)))
}

/// The root `root` names, removed whole, when it is at this moment a plain
/// directory (there, and its canonical path is its key, so no link is on the
/// way and none is at the top) and its path has at least
/// [`WHOLE_REMOVAL_MIN_PARTS`] parts. Blocks.
fn remove_whole_blocking(root: &WorkspaceKey) -> Result<(), CleanerError> {
    let path = match root_of(root) {
        Rooted::Ready(root) => root.path,
        Rooted::Gone => {
            let path = PathBuf::from(root.as_str());
            return Err(CleanerError::Changed(Box::new(Refusal::NotADirectory {
                path,
            })));
        }
        Rooted::Unusable(refusal) => return Err(CleanerError::Changed(Box::new(refusal))),
    };
    if !deep_enough(&path) {
        return Err(CleanerError::Refused(Box::new(Refusal::TooShallow {
            path,
        })));
    }
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in remove_whole)"
    std::fs::remove_dir_all(&path).map_err(|error| CleanerError::Remove(Box::new(error)))
}

impl Cleaner for FsCleaner {
    async fn places(
        &self,
        workspace: &WorkspaceKey,
        recipes: &[PlaceRecipe],
        boundaries: &Boundaries,
        protection: &Protection,
    ) -> Places {
        let (key, owned, bounded) = (workspace.clone(), recipes.to_vec(), boundaries.clone());
        let guarded = protection.clone();
        let searched =
            tokio::task::spawn_blocking(move || places_blocking(&key, &owned, &bounded, &guarded))
                .await;
        match searched {
            Ok(places) => places,
            Err(error) => {
                tracing::warn!(%error, "searching a workspace for places did not finish");
                Places {
                    found: Vec::new(),
                    unreadable: vec![PlaceDir::root()],
                }
            }
        }
    }

    async fn inspect(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        rules: &[(RecipeName, ArtifactRule)],
        boundaries: &Boundaries,
    ) -> Vec<ArtifactCandidate> {
        let (key, place, owned, bounded) = (
            workspace.clone(),
            place.clone(),
            rules.to_vec(),
            boundaries.clone(),
        );
        let looked =
            tokio::task::spawn_blocking(move || inspect_blocking(&key, &place, &owned, &bounded))
                .await;
        match looked {
            Ok(candidates) => candidates,
            Err(error) => {
                tracing::warn!(%error, "looking at a workspace did not finish");
                all_of(rules, DirState::Unreadable)
            }
        }
    }

    async fn holds_boundary(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        boundaries: &Boundaries,
        outputs: &[ArtifactDir],
    ) -> BoundaryAnswer {
        let (key, place, bounded, outputs) = (
            workspace.clone(),
            place.clone(),
            boundaries.clone(),
            outputs.to_vec(),
        );
        let looked = tokio::task::spawn_blocking(move || {
            holds_boundary_blocking(&key, &place, &bounded, &outputs)
        })
        .await;
        match looked {
            Ok(answer) => answer,
            Err(error) => {
                tracing::warn!(%error, "looking for a boundary did not finish");
                BoundaryAnswer::Unreadable
            }
        }
    }

    async fn measure(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        dir: &ArtifactDir,
    ) -> Result<u64, CleanerError> {
        let (key, place, dir) = (workspace.clone(), place.clone(), dir.clone());
        tokio::task::spawn_blocking(move || measure_blocking(&key, &place, &dir))
            .await
            .map_err(|error| CleanerError::Measure(Box::new(Refusal::Task(error))))?
    }

    async fn remove(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        dir: &ArtifactDir,
    ) -> Result<(), CleanerError> {
        let (key, place, dir) = (workspace.clone(), place.clone(), dir.clone());
        tokio::task::spawn_blocking(move || remove_blocking(&key, &place, &dir))
            .await
            .map_err(|error| CleanerError::Remove(Box::new(Refusal::Task(error))))?
    }

    async fn remove_whole(&self, removal: WholeRemoval) -> Result<(), CleanerError> {
        let root = removal.root_key().clone();
        tokio::task::spawn_blocking(move || remove_whole_blocking(&root))
            .await
            .map_err(|error| CleanerError::Remove(Box::new(Refusal::Task(error))))?
    }

    async fn list_contents(&self, request: &ListRequest) -> Result<Vec<ListedName>, EntryRefusal> {
        let frees = request.frees().clone();
        tokio::task::spawn_blocking(move || remove_at::list_contents_blocking(&frees))
            .await
            .unwrap_or(Err(EntryRefusal::Unreadable))
    }

    async fn remove_item(&self, item: RemovalItem) -> ItemOutcome {
        tokio::task::spawn_blocking(move || remove_at::remove_item_blocking(&item))
            .await
            .unwrap_or(ItemOutcome::Failed(RemovalFailure::Other))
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

    // ── the root of a work copy ──────────────────────────────────────────────

    /// A directory two levels down in a fresh temporary directory, so its path
    /// has more than three parts wherever the temporary directory is, and the
    /// directory made, with a file and a directory in it.
    async fn copy_in(parent: &Path) -> PathBuf {
        let copy = parent.join("work").join("copy");
        tokio::fs::create_dir_all(copy.join("src")).await.unwrap();
        tokio::fs::write(copy.join("src").join("main.rs"), "fn main() {}")
            .await
            .unwrap();
        tokio::fs::write(copy.join("notes.txt"), "kept by nobody")
            .await
            .unwrap();
        copy
    }

    /// The key of a directory that exists: its canonical path, as the adapter
    /// of workspaces spells it.
    async fn key_of(dir: &Path) -> WorkspaceKey {
        let canonical = tokio::fs::canonicalize(dir).await.unwrap();
        WorkspaceKey::new(canonical.to_str().unwrap()).unwrap()
    }

    async fn removed_whole(key: &WorkspaceKey) -> Result<(), CleanerError> {
        let key = key.clone();
        tokio::task::spawn_blocking(move || remove_whole_blocking(&key))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_plain_directory_is_removed_whole_with_what_is_in_it_and_nothing_beside_it() {
        let root = tempfile::tempdir().unwrap();
        let copy = copy_in(root.path()).await;
        let beside = copy.parent().unwrap().join("other");
        tokio::fs::create_dir(&beside).await.unwrap();

        removed_whole(&key_of(&copy).await).await.unwrap();

        assert!(!tokio::fs::try_exists(&copy).await.unwrap());
        assert!(tokio::fs::try_exists(&beside).await.unwrap());
    }

    #[tokio::test]
    async fn a_link_is_not_followed_and_what_it_leads_to_is_left() {
        let root = tempfile::tempdir().unwrap();
        let real = copy_in(root.path()).await;
        let link = root.path().join("work").join("link");
        tokio::fs::symlink(&real, &link).await.unwrap();
        // The key of the link as it is written (not as it resolves), as a
        // stale key would be.
        let written = WorkspaceKey::new(link.to_str().unwrap()).unwrap();

        let outcome = removed_whole(&written).await;

        assert!(
            matches!(outcome, Err(CleanerError::Changed(_))),
            "{outcome:?}"
        );
        assert!(tokio::fs::try_exists(real.join("notes.txt")).await.unwrap());
        assert!(tokio::fs::symlink_metadata(&link).await.is_ok());
    }

    #[tokio::test]
    async fn a_file_and_a_directory_that_is_not_there_are_not_removed() {
        let root = tempfile::tempdir().unwrap();
        let copy = copy_in(root.path()).await;
        let file = copy.join("notes.txt");
        let gone = copy.join("never-made");
        for path in [&file, &gone] {
            let key = WorkspaceKey::new(path.to_str().unwrap()).unwrap();
            let outcome = removed_whole(&key).await;
            assert!(
                matches!(outcome, Err(CleanerError::Changed(_))),
                "{outcome:?}"
            );
        }
        assert!(tokio::fs::try_exists(&file).await.unwrap());
    }

    #[tokio::test]
    async fn a_path_near_the_top_is_refused_whatever_it_is_told() {
        // The root has no part, and is a directory, so only the depth refuses it.
        let outcome = removed_whole(&WorkspaceKey::new("/").unwrap()).await;
        assert!(
            matches!(outcome, Err(CleanerError::Refused(_))),
            "{outcome:?}"
        );
    }

    #[test]
    fn a_root_needs_three_parts_to_be_removed_whole() {
        for shallow in ["/", "/Users", "/Users/me", "/home/me"] {
            assert!(!deep_enough(Path::new(shallow)), "{shallow}");
        }
        for deep in ["/Users/me/work", "/work/copies/agent-1", "/a/b/c/d"] {
            assert!(deep_enough(Path::new(deep)), "{deep}");
        }
    }
}
