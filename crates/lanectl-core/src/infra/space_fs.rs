//! The reclaim of space on the file system: the discovery walk of what a
//! scope allows, which directories are resources (their kind, by their name
//! and a marker beside them), the few looks the reclaim makes at one, and the
//! removal of a resource by file descriptor.
//!
//! ```text
//!   walk(scope)          spawn_blocking: from each of Scope::starts (never above it):
//!        a start          one look (lstat): a link or another device ──> passed over;
//!                         a resource by its name and the markers beside it ──> Found, not entered
//!        each directory entered: one look (lstat) at it (a link, another device ──> passed over),
//!                         then one listing; each entry's type is the listing's (no look per entry):
//!             a file or a link                ──> passed over, never a resource
//!             a directory the scope closes    ──> passed over (Scope::refusal)
//!             a directory of a kind:  kind_of(name, the names of the same listing)
//!                  Allowed                    ──> Found (report), not entered
//!                  not allowed                ──> not entered either: a resource is never entered
//!             else, below WALK_DEPTH, not `.git`/`node_modules`, Scope::entry == Enter ──> entered
//!   report(place)        one look at it; touched: the newest time of it and of the AGE_MARKS of
//!                        its kind (a cache: of it and of the directories directly in it); a `.git`
//!                        directly in it ──> holds_work_tree; Scope::closes_inside ──> holds_denied
//!   present(places)      one look (lstat) each: a directory, not a link, is still there
//!   work_tree_below(place)   listings only, WORK_TREE_DEPTH levels down: an entry `.git` ──> Got(true)
//!   measure(scope, places)   only a survey asked for sizes: blocks of every entry (a file with several
//!                            links once), no other device, no place the scope closes; MEASURE_WORKERS
//!                            places at a time
//!   remove(Deletable)    spawn_blocking: remove_at::remove_parts(the directory it lies in, [its name])
//!                        ItemOutcome ──> RemovalOutcome
//!
//!   kind_of (RESOURCES, the one table of the kinds and their markers):
//!            `target` beside Cargo.toml ──> CargoTarget
//!            `build` beside build.gradle(.kts) or settings.gradle(.kts) ──> GradleBuild
//!            `.gradle` beside one of those ──> GradleProject
//!            `node_modules` beside package.json ──> NodeModules
//!            `.venv` beside pyproject.toml, requirements.txt, setup.py, setup.cfg or Pipfile ──> PythonVenv
//!            KNOWN_CACHES below the root: `.cargo/registry`, `.cargo/git`, `.gradle/caches`, `.npm/_cacache`,
//!            `.nuget/packages`, `.cache/*`, `Library/Caches/*` ──> Cache (by its place alone: the
//!            Allow rules of such a cache are the starts of the walk, so it is found without a walk below)
//!            anything else ──> no kind: walked through, never reported
//! ```
//!
//! # Invariants
//!
//! - Only a directory of a known kind is reported. A work tree, a clone, a
//!   source directory and every file are never reported, whatever the rules
//!   allow: the walk goes through them to find the resources inside.
//! - The walk costs one listing and one look for each directory it enters,
//!   and a few looks for each resource it finds; it never looks at a file one
//!   by one, never enters a resource and measures nothing.
//! - The walk asks the domain where to start ([`Scope::starts`]), before it
//!   goes into any directory ([`Scope::entry`]), before it looks at any
//!   directory ([`Scope::refusal`]) and before it reports anything
//!   ([`Scope::verdict`]); it keeps no list of places of its own but the names
//!   no walk of a source tree enters (`tree_names`).
//! - Nothing is followed and no other device is crossed, in the walk, in a
//!   measure and in a removal.
//! - What could not be read is put in `unreadable` or is [`Read::Failed`],
//!   never a zero or a no.
//! - The adapter judges nothing: what may be taken is the domain's.
//! - The file system is read on tokio's blocking pool.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::io;
use std::num::NonZeroUsize;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::remove_at::{EntryRefusal, ItemOutcome, RemovalFailure, remove_parts};
use super::tree_names::{NEVER_ENTERED, WORK_TREE_MARK};
use super::workspace_fs::is_absent;
use crate::app::space::{Found, Remove, Walked, Walker};
use crate::domain::health::Bytes;
use crate::domain::space::{
    Deletable, Entry, Kind, Location, RemovalOutcome, Scope, Trouble, Verdict,
};
use crate::domain::time::Timestamp;
use crate::domain::worktree::Read;

/// A time as microseconds since the epoch; a time before it is negative.
fn timestamp(time: SystemTime) -> Timestamp {
    let micros = match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_micros()).unwrap_or(i64::MAX),
        Err(before) => {
            let back: Duration = before.duration();
            i64::try_from(back.as_micros()).map_or(i64::MIN, |micros| -micros)
        }
    };
    Timestamp::from_micros(micros)
}

/// How many levels below the root the walk goes to find occupants: the
/// children of the root are level 1. A checkout is usually at level 2 or 3
/// (`~/projects/<repo>`, `~/projects/<org>/<repo>`), a worktree of it two more,
/// and a build directory in a crate of a workspace two more again.
pub const WALK_DEPTH: usize = 8;

/// How many levels below a resource the look for a git work tree lists,
/// right before its removal: the resource is level 0. Two reaches a clone put
/// in a `target` (`target/<dep>/.git`) and an editable checkout of a `.venv`
/// (`.venv/src/<package>/.git`).
pub const WORK_TREE_DEPTH: usize = 2;

/// How many places a measure reads at once.
const MEASURE_WORKERS: usize = 8;

/// How many directories directly in a cache are looked at for its age.
const CACHE_AGE_CHILDREN: usize = 64;

/// What a block counts, in bytes (the unit of `st_blocks`).
const BLOCK_BYTES: u64 = 512;

/// The files whose presence beside a `build` or `.gradle` directory makes it
/// Gradle's.
const GRADLE_MARKERS: [&str; 4] = [
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
];

/// The files whose presence beside a `.venv` directory makes it a Python
/// project's.
const PYTHON_MARKERS: [&str; 5] = [
    "pyproject.toml",
    "requirements.txt",
    "setup.py",
    "setup.cfg",
    "Pipfile",
];

/// The resources a project holds: the name of the directory, the kind it is,
/// and the files one of which must lie beside it. The one table of them.
const RESOURCES: [(&str, Kind, &[&str]); 5] = [
    ("target", Kind::CargoTarget, &["Cargo.toml"]),
    ("build", Kind::GradleBuild, &GRADLE_MARKERS),
    (".gradle", Kind::GradleProject, &GRADLE_MARKERS),
    ("node_modules", Kind::NodeModules, &["package.json"]),
    (".venv", Kind::PythonVenv, &PYTHON_MARKERS),
];

/// The caches below the root that a tool keeps for itself, as names below the
/// root; `*` is any one name. The Go module cache (`go/pkg/mod`) is not one:
/// Go makes it read-only, so a removal by file descriptor cannot empty it.
const KNOWN_CACHES: [&[&str]; 7] = [
    &[".cargo", "registry"],
    &[".cargo", "git"],
    &[".gradle", "caches"],
    &[".npm", "_cacache"],
    &[".nuget", "packages"],
    &[".cache", "*"],
    &["Library", "Caches", "*"],
];

/// The places in a resource of each kind that its tool writes when it uses
/// it; with the resource directory itself, the newest of their times is when
/// it was last used. One look each, no walk: a file changed deeper inside
/// without one of these changing is not seen.
///
/// - cargo: a profile directory gets a new entry whenever a binary is linked
///   again, and `.rustc_info.json` is written when the compiler changes;
/// - gradle: `build/tmp` gets the work directories of tasks, and Gradle writes
///   `.gradle/file-system.probe` and `.gradle/buildOutputCleanup` at a build;
/// - npm, pnpm and yarn write their state file in `node_modules` at an
///   install;
/// - a `.venv` gets new entries in `bin` when a package with a command is
///   installed.
const AGE_MARKS: [(Kind, &[&str]); 5] = [
    (Kind::CargoTarget, &["debug", "release", ".rustc_info.json"]),
    (Kind::GradleBuild, &["tmp"]),
    (
        Kind::GradleProject,
        &["file-system.probe", "buildOutputCleanup"],
    ),
    (
        Kind::NodeModules,
        &[
            ".package-lock.json",
            ".modules.yaml",
            ".yarn-state.yml",
            ".yarn-integrity",
        ],
    ),
    (Kind::PythonVenv, &["pyvenv.cfg", "bin"]),
];

/// The reclaim of space on the file system of this machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct SpaceFs;

/// Whether an entry named `name` is directly in `dir`. Blocks.
fn has(dir: &Path, name: &str) -> bool {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
    std::fs::symlink_metadata(dir.join(name)).is_ok()
}

/// The kind of resource the directory `name` of a project is, by the names
/// `beside` it; `None` for anything else.
fn project_kind(name: &OsStr, beside: &HashSet<OsString>) -> Option<Kind> {
    let name = name.to_str()?;
    RESOURCES
        .iter()
        .find(|(dir, _, markers)| {
            *dir == name
                && markers
                    .iter()
                    .any(|marker| beside.contains(OsStr::new(marker)))
        })
        .map(|(_, kind, _)| *kind)
}

/// The markers of a resource named `name` that lie in `parent`, each by one
/// look: for a start of the walk, whose parent is not listed. Blocks.
fn markers_in(parent: &Path, name: &str) -> HashSet<OsString> {
    RESOURCES
        .iter()
        .filter(|(dir, _, _)| *dir == name)
        .flat_map(|(_, _, markers)| markers.iter())
        .filter(|marker| has(parent, marker))
        .map(OsString::from)
        .collect()
}

/// Whether `dir` is one of the known caches below `root`.
fn known_cache(root: &Path, dir: &Path) -> bool {
    let Ok(below) = dir.strip_prefix(root) else {
        return false;
    };
    let names: Vec<String> = below
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            Component::Prefix(_)
            | Component::RootDir
            | Component::CurDir
            | Component::ParentDir => None,
        })
        .collect();
    KNOWN_CACHES.iter().any(|cache| {
        cache.len() == names.len()
            && cache
                .iter()
                .zip(&names)
                .all(|(wanted, name)| *wanted == "*" || *wanted == name.as_str())
    })
}

/// The kind of resource the directory `location`, named `name`, is, with
/// `beside` the names in the directory it lies in; `None` when it is none (a
/// work tree, a clone, a source directory): such a directory is only walked
/// through.
fn kind_of(
    root: &Path,
    location: &Location,
    name: &OsStr,
    beside: &HashSet<OsString>,
) -> Option<Kind> {
    if let Some(kind) = project_kind(name, beside) {
        return Some(kind);
    }
    known_cache(root, location.as_path()).then_some(Kind::Cache)
}

/// The newer of two times.
fn newer(seen: Option<SystemTime>, time: Option<SystemTime>) -> Option<SystemTime> {
    match (seen, time) {
        (Some(seen), Some(time)) => Some(seen.max(time)),
        (seen, time) => seen.or(time),
    }
}

/// When the resource of `kind` at `dir`, whose own metadata is `own`, was
/// last used: the newest time of it and of the places its tool writes when
/// it uses it ([`AGE_MARKS`]); for a cache, of it and of the directories
/// directly in it. `None` when no time could be read. Blocks.
fn touched_of(kind: Kind, dir: &Path, own: &Metadata) -> Option<SystemTime> {
    let mut newest = own.modified().ok();
    if kind == Kind::Cache {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
        let Ok(entries) = std::fs::read_dir(dir) else {
            return newest;
        };
        let children = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .take(CACHE_AGE_CHILDREN);
        for child in children {
            // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
            let time = child.metadata().and_then(|meta| meta.modified());
            newest = newer(newest, time.ok());
        }
        return newest;
    }
    let marks = AGE_MARKS
        .iter()
        .filter(|(of, _)| *of == kind)
        .flat_map(|(_, marks)| marks.iter());
    for mark in marks {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
        let time = std::fs::symlink_metadata(dir.join(mark)).and_then(|meta| meta.modified());
        newest = newer(newest, time.ok());
    }
    newest
}

/// Where the walk is.
struct Walk<'a> {
    scope: &'a Scope,
    device: u64,
    walked: Walked,
    pending: Vec<(Location, usize)>,
}

/// The one look at a directory before it is reported or listed: its metadata
/// when it is a directory (not a link) on the device of the walk; `None` when
/// it is not, when it is gone, or (put in `unreadable`) when it could not be
/// looked at. Blocks.
fn look(walk: &mut Walk<'_>, location: &Location) -> Option<Metadata> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
    let meta = match std::fs::symlink_metadata(location.as_path()) {
        Ok(meta) => meta,
        Err(error) if is_absent(&error) => return None,
        Err(_) => {
            walk.walked.unreadable.push(location.clone());
            return None;
        }
    };
    // The type of a look that does not follow a link: a link is no directory.
    let is_dir = meta.file_type().is_dir();
    (is_dir && meta.dev() == walk.device).then_some(meta)
}

/// One resource of `kind` found at `location`. Blocks.
fn report(walk: &mut Walk<'_>, location: &Location, kind: Kind) {
    let Some(meta) = look(walk, location) else {
        return;
    };
    let path = location.as_path();
    let Some(touched) = touched_of(kind, path, &meta) else {
        walk.walked.unreadable.push(location.clone());
        return;
    };
    walk.walked.found.push(Found {
        location: location.clone(),
        kind,
        touched: timestamp(touched),
        holds_denied: walk.scope.closes_inside(location),
        holds_work_tree: has(path, WORK_TREE_MARK),
    });
}

/// Looks at the directory `location`, named `name`, at `level`, with
/// `beside` the names in the directory it lies in: see the module doc.
fn visit(
    walk: &mut Walk<'_>,
    location: Location,
    name: &OsStr,
    level: usize,
    beside: &HashSet<OsString>,
) {
    let scope = walk.scope;
    // A place the scope closes is not looked at at all: not even its own
    // metadata, nor a marker in it.
    if scope.refusal(&location).is_some() {
        return;
    }
    if let Some(kind) = kind_of(scope.root().as_path(), &location, name, beside) {
        // A resource is never entered: what lies in it goes with it.
        if scope.verdict(&location) == Verdict::Allowed {
            report(walk, &location, kind);
        }
        return;
    }
    let never = name
        .to_str()
        .is_some_and(|name| NEVER_ENTERED.contains(&name));
    if level >= WALK_DEPTH || never {
        return;
    }
    if scope.entry(&location) == Entry::Enter {
        walk.pending.push((location, level));
    }
}

/// Looks at a start of the walk, whose parent is not listed: its markers are
/// looked for one by one. Blocks.
fn visit_start(walk: &mut Walk<'_>, start: &Location) {
    let root = walk.scope.root();
    let level = start.parts().len().saturating_sub(root.parts().len());
    if level == 0 {
        if walk.scope.entry(start) == Entry::Enter {
            walk.pending.push((start.clone(), 0));
        }
        return;
    }
    let (Some(parent), Some(name)) = (start.parent(), start.name()) else {
        return;
    };
    let beside = markers_in(parent.as_path(), &name);
    visit(
        walk,
        start.clone(),
        OsStr::new(name.as_str()),
        level,
        &beside,
    );
}

/// Lists one directory of the walk and visits each directory in it. Blocks.
fn list(walk: &mut Walk<'_>, dir: &Location, level: usize) {
    if look(walk, dir).is_none() {
        return;
    }
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
    let entries = match std::fs::read_dir(dir.as_path()) {
        Ok(entries) => entries,
        Err(error) if is_absent(&error) => return,
        Err(_) => {
            walk.walked.unreadable.push(dir.clone());
            return;
        }
    };
    let mut names: HashSet<OsString> = HashSet::new();
    let mut dirs: Vec<OsString> = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            walk.walked.unreadable.push(dir.clone());
            continue;
        };
        let name = entry.file_name();
        // The type the listing gave: no look at the entry itself. A link is
        // not a directory here.
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            dirs.push(name.clone());
        }
        names.insert(name);
    }
    dirs.sort();
    for name in dirs {
        let Ok(location) = Location::new(dir.as_path().join(&name)) else {
            continue;
        };
        visit(walk, location, &name, level + 1, &names);
    }
}

/// The whole walk of `scope`. Blocks.
fn walk_blocking(scope: &Scope) -> Walked {
    let root = scope.root();
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
    let device = match std::fs::metadata(root.as_path()) {
        // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
        Ok(meta) if meta.is_dir() => meta.dev(),
        Ok(_) | Err(_) => {
            return Walked {
                found: Vec::new(),
                unreadable: vec![root.clone()],
            };
        }
    };
    let mut walk = Walk {
        scope,
        device,
        walked: Walked::default(),
        pending: Vec::new(),
    };
    for start in scope.starts() {
        visit_start(&mut walk, &start);
    }
    while let Some((dir, level)) = walk.pending.pop() {
        list(&mut walk, &dir, level);
    }
    walk.walked
}

/// For each of `places`, whether a directory (not a link) is there. Blocks.
fn present_blocking(places: &[Location]) -> Vec<bool> {
    places
        .iter()
        .map(|place| {
            // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in present)"
            match std::fs::symlink_metadata(place.as_path()) {
                Ok(meta) => meta.file_type().is_dir(),
                Err(error) => !is_absent(&error),
            }
        })
        .collect()
}

/// Whether an entry `.git` lies in `at` or in a directory down to
/// [`WORK_TREE_DEPTH`] levels below it, by listings only. Blocks.
fn work_tree_below_blocking(at: &Path) -> Read<bool> {
    let mut pending: Vec<(PathBuf, usize)> = vec![(at.to_path_buf(), 0)];
    while let Some((dir, depth)) = pending.pop() {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in work_tree_below)"
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if is_absent(&error) => continue,
            Err(_) => return Read::Failed,
        };
        for entry in entries {
            let Ok(entry) = entry else {
                return Read::Failed;
            };
            if entry.file_name() == WORK_TREE_MARK {
                return Read::Got(true);
            }
            if depth < WORK_TREE_DEPTH && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push((entry.path(), depth + 1));
            }
        }
    }
    Read::Got(false)
}

/// The bytes `meta` adds to a total: its blocks, a file with more than one
/// link the first time it is seen.
fn counted(meta: &Metadata, seen: &mut HashSet<(u64, u64)>) -> u64 {
    // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
    if meta.nlink() > 1 && !meta.is_dir() && !seen.insert((meta.dev(), meta.ino())) {
        return 0;
    }
    meta.blocks().saturating_mul(BLOCK_BYTES)
}

/// The blocks below `top` on its own device, no place the scope closes
/// entered. Blocks.
///
/// # Errors
///
/// What the file system said when `top` or anything below it could not be
/// read.
fn measure_one(scope: &Scope, top: &Location) -> io::Result<u64> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in measure)"
    let own = std::fs::symlink_metadata(top.as_path())?;
    let device = own.dev();
    let mut seen = HashSet::new();
    let mut size = counted(&own, &mut seen);
    // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
    if !own.is_dir() {
        return Ok(size);
    }
    let mut pending = vec![top.clone()];
    while let Some(dir) = pending.pop() {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in measure)"
        let entries = match std::fs::read_dir(dir.as_path()) {
            Ok(entries) => entries,
            Err(error) if dir != *top && is_absent(&error) => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in measure)"
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(error) if is_absent(&error) => continue,
                Err(error) => return Err(error),
            };
            if meta.dev() != device {
                // A mount inside: not counted, not entered; a removal leaves it.
                continue;
            }
            size = size.saturating_add(counted(&meta, &mut seen));
            if !meta.file_type().is_dir() {
                continue;
            }
            let Ok(child) = Location::new(dir.as_path().join(entry.file_name())) else {
                continue;
            };
            if scope.refusal(&child).is_none() {
                pending.push(child);
            }
        }
    }
    Ok(size)
}

/// The space each of `places` takes, [`MEASURE_WORKERS`] at a time. Blocks.
fn measure_blocking(scope: &Scope, places: &[Location]) -> Vec<Read<Bytes>> {
    let workers = std::thread::available_parallelism()
        .map_or(1, NonZeroUsize::get)
        .min(MEASURE_WORKERS)
        .min(places.len())
        .max(1);
    let next = AtomicUsize::new(0);
    let mut sizes = vec![Read::Failed; places.len()];
    std::thread::scope(|threads| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                threads.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(place) = places.get(index) else {
                            break;
                        };
                        let size = match measure_one(scope, place) {
                            Ok(size) => Read::Got(Bytes::new(size)),
                            Err(error) => {
                                tracing::warn!(%place, %error, "a resource could not be measured");
                                Read::Failed
                            }
                        };
                        done.push((index, size));
                    }
                    done
                })
            })
            .collect();
        for handle in handles {
            let Ok(done) = handle.join() else {
                continue;
            };
            for (index, size) in done {
                if let Some(slot) = sizes.get_mut(index) {
                    *slot = size;
                }
            }
        }
    });
    sizes
}

impl Walker for SpaceFs {
    async fn walk(&self, scope: &Scope) -> Walked {
        let root = scope.root().clone();
        let scope = scope.clone();
        match tokio::task::spawn_blocking(move || walk_blocking(&scope)).await {
            Ok(walked) => walked,
            Err(error) => {
                tracing::warn!(%error, "the walk for space did not finish");
                Walked {
                    found: Vec::new(),
                    unreadable: vec![root],
                }
            }
        }
    }

    async fn present(&self, places: Vec<Location>) -> Vec<bool> {
        let count = places.len();
        match tokio::task::spawn_blocking(move || present_blocking(&places)).await {
            Ok(present) => present,
            Err(error) => {
                tracing::warn!(%error, "the look at the places kept did not finish");
                vec![true; count]
            }
        }
    }

    async fn work_tree_below(&self, at: &Location) -> Read<bool> {
        let at = at.as_path().to_path_buf();
        tokio::task::spawn_blocking(move || work_tree_below_blocking(&at))
            .await
            .unwrap_or(Read::Failed)
    }

    async fn measure(&self, scope: &Scope, places: Vec<Location>) -> Vec<Read<Bytes>> {
        let count = places.len();
        let scope = scope.clone();
        tokio::task::spawn_blocking(move || measure_blocking(&scope, &places))
            .await
            .unwrap_or_else(|_| vec![Read::Failed; count])
    }
}

/// What a removal of the file system came to, in the domain's words.
fn outcome_of(item: ItemOutcome) -> RemovalOutcome {
    match item {
        ItemOutcome::Removed { kept_mounts: 0 } => RemovalOutcome::Removed,
        ItemOutcome::Removed { .. } => RemovalOutcome::PartlyRemoved(Trouble::KeptMount),
        ItemOutcome::Absent => RemovalOutcome::Absent,
        ItemOutcome::Refused(refusal) => RemovalOutcome::Failed(match refusal {
            EntryRefusal::Moved | EntryRefusal::NotADirectory => Trouble::Moved,
            EntryRefusal::TooShallow => Trouble::TooShallow,
            EntryRefusal::Link { .. } => Trouble::Link,
            EntryRefusal::OtherVolume { .. } => Trouble::OtherVolume,
            EntryRefusal::Unreadable => Trouble::Unreadable,
        }),
        ItemOutcome::Failed(failure) => match failure {
            RemovalFailure::NotEmptied => RemovalOutcome::PartlyRemoved(Trouble::NotEmptied),
            RemovalFailure::TooDeep => RemovalOutcome::PartlyRemoved(Trouble::TooDeep),
            RemovalFailure::PermissionDenied => RemovalOutcome::Failed(Trouble::PermissionDenied),
            RemovalFailure::Busy => RemovalOutcome::Failed(Trouble::Busy),
            RemovalFailure::NoDescriptors => RemovalOutcome::Failed(Trouble::NoDescriptors),
            RemovalFailure::Other => RemovalOutcome::Failed(Trouble::Other),
        },
    }
}

impl Remove for SpaceFs {
    async fn remove(&self, target: &Deletable) -> RemovalOutcome {
        let location = target.location();
        let parent = location
            .parent()
            .and_then(|parent| parent.as_path().to_str().map(str::to_owned));
        let name = location
            .as_path()
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned);
        let (Some(parent), Some(name)) = (parent, name) else {
            return RemovalOutcome::Failed(Trouble::Unreadable);
        };
        match tokio::task::spawn_blocking(move || remove_parts(&parent, &[name.as_str()])).await {
            Ok(item) => outcome_of(item),
            Err(error) => {
                tracing::warn!(%error, "a removal for space did not finish");
                RemovalOutcome::Failed(Trouble::Other)
            }
        }
    }
}
