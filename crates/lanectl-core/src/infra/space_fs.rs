//! The reclaim of space on the file system: the walk of what a scope allows,
//! what a directory is (its kind, by the markers beside it), and the removal
//! of an occupant by file descriptor.
//!
//! ```text
//!   walk(scope)          spawn_blocking: the children of the root are listed, then, for each entry:
//!        symlink_metadata          a link ──> passed over (never followed); another device ──> passed over
//!        scope.verdict             Denied ──> nothing is reported of it
//!        a directory:   kind_of(root, dir, name)
//!             a kind, allowed               ──> Found (measured); build output and caches are not gone into,
//!                                               a work tree is (what is inside it is found too)
//!             no kind, allowed as Explicit  ──> Found Kind::Other (measured), not gone into
//!             else, below WALK_DEPTH, not `.git`/`node_modules`, scope.entry == Enter ──> gone into
//!        a file allowed as Explicit         ──> Found Kind::Other
//!   measure(place)       blocks (a file with several links once), the newest mtime; a link is counted as
//!                        itself and not followed, another device is not counted or entered, and a place
//!                        inside that the scope closes is not entered and makes `holds_denied`; in an
//!                        occupant of Kind::Other (not gone into by the walk), a `.git` anywhere below
//!                        makes `holds_denied` too: the git work in it was never judged
//!   remove(Deletable)    spawn_blocking: remove_at::remove_parts(the directory it lies in, [its name])
//!                        ItemOutcome ──> RemovalOutcome
//!
//!   kind_of: `target` beside Cargo.toml ──> CargoTarget; `build` beside a Gradle build file ──> GradleBuild;
//!            `.gradle` beside one ──> GradleProject; `node_modules` beside package.json ──> NodeModules;
//!            `.git` a directory in it ──> Clone, a file ──> Worktree;
//!            `<root>/.cargo/registry`, `<root>/.cargo/git`, `<root>/.gradle/caches`, `<root>/.npm/_cacache`,
//!            `<root>/.cache/*`, `<root>/Library/Caches/*` ──> Cache
//! ```
//!
//! # Invariants
//!
//! - The walk asks the domain before it goes into any directory
//!   ([`Scope::entry`]) and before it reports anything ([`Scope::verdict`]); it
//!   keeps no list of places of its own but the names no walk of a source tree
//!   enters (`tree_names`).
//! - Nothing is followed and no other device is crossed, in the walk, in a
//!   measure and in a removal.
//! - What could not be read is put in `unreadable`, never measured as zero.
//! - The adapter judges nothing: what may be taken is the domain's.
//! - The file system is read on tokio's blocking pool.

use std::collections::HashSet;
use std::fs::Metadata;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::remove_at::{EntryRefusal, ItemOutcome, RemovalFailure, remove_parts};
use super::tree_names::{NEVER_ENTERED, WORK_TREE_MARK};
use super::workspace_fs::is_absent;
use crate::app::space::{Found, Remove, Walked, Walker};
use crate::domain::health::Bytes;
use crate::domain::space::{
    Allowance, Deletable, Effect, Entry, Kind, Location, Origin, RemovalOutcome, Scope, Trouble,
    Verdict,
};
use crate::domain::time::Timestamp;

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

/// The caches below the root that a tool keeps for itself, as names below the
/// root; `*` is any one name.
const KNOWN_CACHES: [&[&str]; 6] = [
    &[".cargo", "registry"],
    &[".cargo", "git"],
    &[".gradle", "caches"],
    &[".npm", "_cacache"],
    &[".cache", "*"],
    &["Library", "Caches", "*"],
];

/// Names an ignored entry of a work tree may have that the system writes again
/// on its own.
const SYSTEM_LITTER: [&str; 1] = [".DS_Store"];

/// The reclaim of space on the file system of this machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct SpaceFs;

/// Whether an entry named `name` is directly in `dir`. Blocks.
fn has(dir: &Path, name: &str) -> bool {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk and git_state)"
    std::fs::symlink_metadata(dir.join(name)).is_ok()
}

/// The kind of build output `name` is in the directory `parent`, by the
/// markers beside it; `None` for anything else. Blocks.
pub(super) fn output_kind(parent: &Path, name: &str) -> Option<Kind> {
    match name {
        "target" if has(parent, "Cargo.toml") => Some(Kind::CargoTarget),
        "build" if GRADLE_MARKERS.iter().any(|marker| has(parent, marker)) => {
            Some(Kind::GradleBuild)
        }
        ".gradle" if GRADLE_MARKERS.iter().any(|marker| has(parent, marker)) => {
            Some(Kind::GradleProject)
        }
        "node_modules" if has(parent, "package.json") => Some(Kind::NodeModules),
        _ => None,
    }
}

/// Whether an ignored entry `name` in `parent` is written again by a build or
/// by the system. Blocks.
pub(super) fn regenerates(parent: &Path, name: &str) -> bool {
    SYSTEM_LITTER.contains(&name) || output_kind(parent, name).is_some()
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

/// What the directory `dir`, named `name`, is. Blocks.
fn kind_of(root: &Path, dir: &Path, name: &str) -> Option<Kind> {
    if let Some(kind) = dir.parent().and_then(|parent| output_kind(parent, name)) {
        return Some(kind);
    }
    if known_cache(root, dir) {
        return Some(Kind::Cache);
    }
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
    match std::fs::symlink_metadata(dir.join(WORK_TREE_MARK)) {
        // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
        Ok(meta) if meta.is_dir() => Some(Kind::Clone),
        Ok(_) => Some(Kind::Worktree),
        Err(_) => None,
    }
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

/// What a measure of one place found.
struct Measured {
    size: u64,
    newest: Option<SystemTime>,
    holds_denied: bool,
}

/// The newer of two times.
fn newer(seen: Option<SystemTime>, time: io::Result<SystemTime>) -> Option<SystemTime> {
    match (seen, time.ok()) {
        (Some(seen), Some(time)) => Some(seen.max(time)),
        (seen, time) => seen.or(time),
    }
}

/// The blocks below `top` on `device`, and the newest time written. Blocks.
///
/// When `git_work_closes` (an occupant of no known origin, taken because a
/// rule names it), a git work tree found anywhere below it (an entry named
/// [`WORK_TREE_MARK`]) makes `holds_denied` as a denied place does: the walk
/// does not go into such an occupant, so the work tree is never judged, and
/// removing the occupant would remove whatever uncommitted or unpushed work it
/// holds.
///
/// # Errors
///
/// What the file system said when `top` or anything below it could not be
/// read.
fn measure(
    scope: &Scope,
    top: &Location,
    device: u64,
    git_work_closes: bool,
) -> io::Result<Measured> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
    let own = std::fs::symlink_metadata(top.as_path())?;
    let mut seen = HashSet::new();
    let mut measured = Measured {
        size: counted(&own, &mut seen),
        newest: newer(None, own.modified()),
        holds_denied: false,
    };
    // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
    if !own.is_dir() {
        return Ok(measured);
    }
    let files_may_be_denied = scope.rules().iter().any(|rule| rule.effect == Effect::Deny);
    let mut pending = vec![top.clone()];
    while let Some(dir) = pending.pop() {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
        let entries = match std::fs::read_dir(dir.as_path()) {
            Ok(entries) => entries,
            Err(error) if dir != *top && is_absent(&error) => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(error) if is_absent(&error) => continue,
                Err(error) => return Err(error),
            };
            if meta.dev() != device {
                // A mount inside: not counted, not entered; a removal leaves it.
                continue;
            }
            measured.size = measured.size.saturating_add(counted(&meta, &mut seen));
            measured.newest = newer(measured.newest, meta.modified());
            if git_work_closes && entry.file_name() == WORK_TREE_MARK {
                measured.holds_denied = true;
                continue;
            }
            // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
            let is_dir = meta.is_dir();
            if !is_dir && !files_may_be_denied {
                continue;
            }
            let Ok(child) = Location::new(dir.as_path().join(entry.file_name())) else {
                measured.holds_denied = true;
                continue;
            };
            if scope.refusal(&child).is_some() {
                measured.holds_denied = true;
                continue;
            }
            if is_dir {
                pending.push(child);
            }
        }
    }
    Ok(measured)
}

/// One occupant found at `location`, measured; into `unreadable` when it could
/// not be. Blocks.
fn report(
    scope: &Scope,
    location: &Location,
    kind: Kind,
    allowance: Allowance,
    device: u64,
    walked: &mut Walked,
) {
    match measure(scope, location, device, kind == Kind::Other) {
        Ok(Measured {
            size,
            newest: Some(newest),
            holds_denied,
        }) => walked.found.push(Found {
            location: location.clone(),
            kind,
            size: Bytes::new(size),
            touched: timestamp(newest),
            allowance,
            holds_denied,
        }),
        Ok(Measured { newest: None, .. }) => walked.unreadable.push(location.clone()),
        Err(error) => {
            tracing::warn!(place = %location, %error, "an occupant of the disk could not be measured");
            walked.unreadable.push(location.clone());
        }
    }
}

/// Where the walk is.
struct Walk<'a> {
    scope: &'a Scope,
    device: u64,
}

/// Looks at one entry of a listed directory: see the module doc. Blocks.
fn visit(
    walk: &Walk<'_>,
    location: &Location,
    level: usize,
    walked: &mut Walked,
    pending: &mut Vec<(Location, usize)>,
) {
    let path = location.as_path();
    // A place the scope closes is not looked at at all: not even its own
    // metadata, nor a marker in it.
    if walk.scope.refusal(location).is_some() {
        return;
    }
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if is_absent(&error) => return,
        Err(_) => {
            walked.unreadable.push(location.clone());
            return;
        }
    };
    if meta.file_type().is_symlink() || meta.dev() != walk.device {
        return;
    }
    let verdict = walk.scope.verdict(location);
    // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
    if !meta.is_dir() {
        if verdict == Verdict::Allowed(Allowance::Explicit) {
            report(
                walk.scope,
                location,
                Kind::Other,
                Allowance::Explicit,
                walk.device,
                walked,
            );
        }
        return;
    }
    let name = location.name().unwrap_or_default();
    let kind = kind_of(walk.scope.root().as_path(), path, &name);
    match (kind, verdict) {
        (Some(kind), Verdict::Allowed(allowance)) => {
            report(walk.scope, location, kind, allowance, walk.device, walked);
            if kind.origin() != Origin::GitWork {
                return;
            }
        }
        (None, Verdict::Allowed(Allowance::Explicit)) => {
            report(
                walk.scope,
                location,
                Kind::Other,
                Allowance::Explicit,
                walk.device,
                walked,
            );
            return;
        }
        _ => {}
    }
    if level >= WALK_DEPTH || NEVER_ENTERED.contains(&name.as_str()) {
        return;
    }
    if walk.scope.entry(location) == Entry::Enter {
        pending.push((location.clone(), level));
    }
}

/// The whole walk of `scope`. Blocks.
fn walk_blocking(scope: &Scope) -> Walked {
    let mut walked = Walked::default();
    let root = scope.root();
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
    let device = match std::fs::metadata(root.as_path()) {
        // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
        Ok(meta) if meta.is_dir() => meta.dev(),
        Ok(_) | Err(_) => {
            walked.unreadable.push(root.clone());
            return walked;
        }
    };
    let walk = Walk { scope, device };
    let mut pending: Vec<(Location, usize)> = vec![(root.clone(), 0)];
    while let Some((dir, level)) = pending.pop() {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in walk)"
        let entries = match std::fs::read_dir(dir.as_path()) {
            Ok(entries) => entries,
            Err(error) if is_absent(&error) => continue,
            Err(_) => {
                walked.unreadable.push(dir);
                continue;
            }
        };
        let mut children = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => children.push(entry.file_name()),
                Err(_) => walked.unreadable.push(dir.clone()),
            }
        }
        children.sort();
        for name in children {
            let Ok(location) = Location::new(dir.as_path().join(&name)) else {
                continue;
            };
            visit(&walk, &location, level + 1, &mut walked, &mut pending);
        }
    }
    walked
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
