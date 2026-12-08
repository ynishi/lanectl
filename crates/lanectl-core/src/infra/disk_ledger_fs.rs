//! The ledger's reads of the file system: what a root takes, when it was last
//! written, how a keep stands to it, and the census walk.
//!
//! ```text
//!   measure(root)            ──> Read<Bytes>          blocks of everything below, links not followed
//!   last_written(root)       ──> Read<LastWritten>    newest mtime of the entries to LAST_WRITTEN_DEPTH levels
//!   keep_relation(root, keeps) ──> Vec<KeepRelation>  by path components, as the workspace adapter does
//!   root_place(root, others, workspaces) ──> RootPlace  Missing | NotPlainDir (a link, a file) | Overlaps(another root, a
//!                                                    known workspace, or a guarded directory) | Unknown | Plain; the paths
//!                                                    made canonical first
//!   survey(scan, protection, holdings, top, reported, at)
//!       scan roots ──resolve──> one walk each ──> a node for each directory down to SURVEY_DEPTH
//!                                 (the bytes of deeper directories and of files are the node they lie in)
//!       before a root or a directory is entered: entrance(protection.standing_of(path)), the domain's
//!                                 judgement; a place it keeps out of is not entered, and is a Withheld
//!       nodes ──fold sizes up──> the `top` largest ──> TopDir { size, Placement, nearest listed ancestor }
//!       each holding ──measure──> HeldSize { size, the listed directory its root lies in }
//!       each reported directory ──symlink_metadata──> DirState
//! ```
//!
//! # Invariants
//!
//! - It only reads, and follows no link: a link is counted as the link, and a
//!   link to a directory is not entered. The one link that is followed is the
//!   spelling of a root or a scan root, which is made canonical the way a keep
//!   is, so that two spellings of one place compare as one.
//! - A size counts the blocks a file takes (`blocks * 512`), not its length, so
//!   a sparse disk image counts what it takes. A file with several hard links
//!   is counted once in [`measure`](DiskLedgerProbe::measure), and once in
//!   each walk of a scan root, so that a root and a directory it lies in count
//!   it alike. A root is measured, and its time read, where its spelling
//!   leads, the place it is compared as.
//! - What could not be read is never a smaller number: a root, or anything
//!   below it, that could not be read makes `measure` and `last_written`
//!   [`Read::Failed`]. An entry that is gone between the listing and the look
//!   is passed over, as a build removes files as it goes. A root that is not
//!   there takes nothing and has no time.
//! - The census walk does not stop at a directory it cannot read: the directory
//!   it lies in (down to the depth that is listed) is put in `unreadable`, and
//!   so are the ones above it, because their sizes are then not all there.
//! - The census walk does not enter a place the domain keeps it out of
//!   ([`entrance`]): the walk asks, for the scan root as written, for the place
//!   it leads to, and for each directory before it is listed, and keeps no
//!   names of its own. A place that is kept out is looked at as an entry of the
//!   directory it lies in (its own blocks are counted there) and is not
//!   listed, opened or measured, so nothing in it is counted. It is a
//!   [`Withheld`] of the snapshot with the reason
//!   [`WithheldWhy::Protected`], and the listed directory it lies in, and the
//!   ones above it, are [`WithheldWhy::ShortOfProtected`]: that is a choice not
//!   to look, and it is not put in `unreadable`, which is for a read that
//!   failed. A scan root that is, or leads to, such a place is not walked.
//!   With the home not known on a platform that has such places
//!   ([`Protection::HomeUnknown`]), or one that cannot be made canonical, no
//!   scan root is walked and each is [`WithheldWhy::HomeUnknown`]. The home is
//!   made canonical, like a scan root, before paths are compared with it. A
//!   platform that has no such place ([`Protection::NoPlaces`]) walks as it
//!   always did.
//! - Paths are compared here, by components and not by text: which listed
//!   directory lies in which, which root a directory is under (the deepest wins),
//!   which listed directory a root lies in. The domain gets values for it.
//!   When a root cannot be made canonical no directory can be placed, and each
//!   is [`Placement::Unknown`].
//! - Where the root of a work copy stands is told the same way: the root as it is
//!   written must be a directory and not a link (`symlink_metadata`), and it and
//!   every other root, every known workspace it is asked against, and the guarded
//!   directories the adapter was built with ([`GuardedDirs`]: the home, and the
//!   settings and state of lanectl), are made canonical and compared by
//!   components, so a root written through a link is the place it leads to. A
//!   root that is, contains, or lies inside another root or a known workspace
//!   overlaps it (a workspace that is gone is passed over); it also overlaps a
//!   guarded directory it is or contains, and one it lies inside unless that
//!   directory allows it (the home does). It reads no file below the root.
//! - A listed directory under a root, when the root itself is not listed, has no
//!   `parent`, and a root inside another root has no `within`: what lies inside
//!   a root is counted in that root's size, and is not taken from the directory
//!   the root lies in a second time.
//! - A directory whose name is not UTF-8 cannot be a [`DirPath`]: it is not
//!   listed, and its size is counted in the listed directory it lies in.
//! - The file system is read on tokio's blocking pool. A task that did not
//!   finish answers [`Read::Failed`] (and, for the census, a snapshot that says
//!   every scan root, root and reported directory could not be read), never an
//!   empty answer.

use core::num::NonZeroU16;
use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::output_clock_fs::timestamp;
use super::workspace_fs::{is_absent, keep_relation_of, resolved};
use crate::app::ports::DiskLedgerProbe;
use crate::domain::census::{
    CensusRoot, DirPath, DirState, Entrance, HeldSize, HomeDir, Placement, Protection, Snapshot,
    TopDir, Withheld, WithheldWhy, entrance,
};
use crate::domain::cleanup::{Keep, KeepRelation};
use crate::domain::health::Bytes;
use crate::domain::holding::{GuardedDir, HoldingRoot, LastWritten, OverlapWith, RootPlace};
use crate::domain::ids::{HoldingName, WorkspaceKey};
use crate::domain::time::Timestamp;
use crate::domain::worktree::Read;

/// How many levels below a root the newest modification time is looked for: the
/// entries of the root, theirs, and theirs again. A cache or a log is written at
/// its top levels, and a walk of all of it would cost what a size costs.
pub const LAST_WRITTEN_DEPTH: usize = 3;

/// How many levels below a scan root a directory can be listed by the census:
/// the scan root is level 0. What lies deeper is counted in the listed
/// directory it lies in.
pub const SURVEY_DEPTH: usize = 3;

/// What a block counts, in bytes, whatever the size of a block of the file
/// system: the unit of `st_blocks`.
const BLOCK_BYTES: u64 = 512;

/// Reads the file system for the ledger.
#[derive(Debug, Clone, Copy, Default)]
pub struct DiskLedgerFs;

/// The directories lanectl never removes, and where they are: the guard of
/// [`DiskLedgerProbe::root_place`], which the assembly of the adapters gives
/// the adapter of a machine. None is given to a bare [`DiskLedgerFs`], which
/// then tells a root apart from the other roots only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuardedDirs(Vec<(GuardedDir, PathBuf)>);

impl GuardedDirs {
    /// These guarded directories and `dir`, which is the place of `which`.
    #[must_use]
    pub fn with(mut self, which: GuardedDir, dir: PathBuf) -> Self {
        self.0.push((which, dir));
        self
    }
}

/// The bytes a file takes: its blocks.
fn blocks_of(meta: &Metadata) -> u64 {
    meta.blocks().saturating_mul(BLOCK_BYTES)
}

/// The bytes `meta` adds to a total. A file with more than one link is counted
/// the first time it is seen.
fn counted(meta: &Metadata, seen: &mut HashSet<(u64, u64)>) -> u64 {
    // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
    if meta.nlink() > 1 && !meta.is_dir() && !seen.insert((meta.dev(), meta.ino())) {
        return 0;
    }
    blocks_of(meta)
}

/// The bytes the blocks below `top` take, `top` itself included, links not
/// followed. A `top` that is not there takes nothing. Blocks.
///
/// # Errors
///
/// What the file system said when `top` or anything below it could not be read.
fn blocks_below(top: &Path) -> io::Result<u64> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in measure)"
    let own = match std::fs::symlink_metadata(top) {
        Ok(meta) => meta,
        Err(error) if is_absent(&error) => return Ok(0),
        Err(error) => return Err(error),
    };
    let mut seen = HashSet::new();
    let mut total = counted(&own, &mut seen);
    // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
    if !own.is_dir() {
        return Ok(total);
    }
    let mut pending = vec![top.to_path_buf()];
    while let Some(dir) = pending.pop() {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in measure)"
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if dir != top && is_absent(&error) => continue,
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
            total = total.saturating_add(counted(&meta, &mut seen));
            // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
            if meta.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    Ok(total)
}

/// The newest modification time of the entries below `top` down to
/// [`LAST_WRITTEN_DEPTH`] levels, links not followed; `None` when there is no
/// entry. A `top` that is not there has none, and a `top` that is a file (a
/// disk image, a log) is its own time. Blocks.
///
/// # Errors
///
/// What the file system said when a directory could not be listed or an entry
/// could not be looked at.
fn newest_below(top: &Path) -> io::Result<Option<SystemTime>> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in last_written)"
    let own = match std::fs::symlink_metadata(top) {
        Ok(meta) => meta,
        Err(error) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
    if !own.is_dir() {
        return own.modified().map(Some);
    }
    let mut newest: Option<SystemTime> = None;
    let mut level = vec![top.to_path_buf()];
    for _ in 0..LAST_WRITTEN_DEPTH {
        let mut next = Vec::new();
        for dir in &level {
            // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in last_written)"
            let entries = match std::fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(error) if is_absent(&error) => continue,
                Err(error) => return Err(error),
            };
            for entry in entries {
                let entry = entry?;
                // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in last_written)"
                let meta = match entry.metadata() {
                    Ok(meta) => meta,
                    Err(error) if is_absent(&error) => continue,
                    Err(error) => return Err(error),
                };
                let time = meta.modified()?;
                newest = Some(newest.map_or(time, |seen| seen.max(time)));
                // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
                if meta.is_dir() {
                    next.push(entry.path());
                }
            }
        }
        level = next;
    }
    Ok(newest)
}

/// One directory the census may list, with what is counted in it so far.
struct Node {
    path: PathBuf,
    /// The node of the directory this one lies in, in the same walk.
    parent: Option<usize>,
    /// What it takes, once the sizes have been folded up.
    size: u64,
    /// Whether something in it, or below it, could not be read.
    unread: bool,
    /// Whether a protected place is in it, or below it, and was not entered.
    short: bool,
}

fn mark_unread(nodes: &mut [Node], index: usize) {
    if let Some(node) = nodes.get_mut(index) {
        node.unread = true;
    }
}

fn mark_short(nodes: &mut [Node], index: usize) {
    if let Some(node) = nodes.get_mut(index) {
        node.short = true;
    }
}

/// Why the census does not enter a directory the domain judged, or `None` when
/// it may. The judgement itself is the domain's ([`entrance`]); this only turns
/// its answer into the reason a snapshot keeps.
fn why_not_entered(judged: Entrance) -> Option<WithheldWhy> {
    match judged {
        Entrance::Open => None,
        Entrance::Protected(_) => Some(WithheldWhy::Protected),
        Entrance::HomeUnknown => Some(WithheldWhy::HomeUnknown),
    }
}

/// Why the census does not enter `path`, asking the domain where it stands
/// against the home.
fn kept_out(protection: &Protection, path: &Path) -> Option<WithheldWhy> {
    why_not_entered(entrance(&protection.standing_of(path)))
}

/// The protection with its home made canonical, the way the paths of the walk
/// are, so that a home reached through a link compares with them. A home that
/// cannot be made canonical cannot be compared with anything: it is not known.
fn made_canonical(protection: &Protection) -> Protection {
    let Protection::InHome(home) = protection else {
        return protection.clone();
    };
    let real = resolved(Path::new(home.as_str()))
        .ok()
        .and_then(|real| real.to_str().and_then(|text| HomeDir::new(text).ok()));
    real.map_or(Protection::HomeUnknown, Protection::InHome)
}

fn add_bytes(nodes: &mut [Node], index: usize, bytes: u64) {
    if let Some(node) = nodes.get_mut(index) {
        node.size = node.size.saturating_add(bytes);
    }
}

/// Walks below `scan` (a canonical directory) and makes a node of it and of each
/// directory down to [`SURVEY_DEPTH`]. A directory the domain says the census
/// must not enter ([`entrance`]) is looked at as an entry of its directory, for
/// the blocks it takes itself, and no more: it is not listed or opened, and
/// goes into `withheld`. Blocks.
///
/// # Errors
///
/// What the file system said when `scan` itself could not be looked at, or is
/// not a directory.
fn walk_into(
    scan: &Path,
    protection: &Protection,
    nodes: &mut Vec<Node>,
    withheld: &mut Vec<Withheld>,
) -> io::Result<()> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in survey)"
    let own = std::fs::symlink_metadata(scan)?;
    // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
    if !own.is_dir() {
        return Err(io::Error::from(io::ErrorKind::NotADirectory));
    }
    let first = nodes.len();
    nodes.push(Node {
        path: scan.to_path_buf(),
        parent: None,
        size: blocks_of(&own),
        unread: false,
        short: false,
    });
    // A file with more than one link is counted once in the walk, as `measure`
    // counts it, so that a root and the directory it lies in agree.
    let mut seen = HashSet::new();
    // (directory, the node its bytes are counted in, its level)
    let mut pending = vec![(scan.to_path_buf(), first, 0_usize)];
    while let Some((dir, owner, level)) = pending.pop() {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in survey)"
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if is_absent(&error) => continue,
            Err(_) => {
                mark_unread(nodes, owner);
                continue;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                mark_unread(nodes, owner);
                continue;
            };
            // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in survey)"
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(error) if is_absent(&error) => continue,
                Err(_) => {
                    mark_unread(nodes, owner);
                    continue;
                }
            };
            let bytes = counted(&meta, &mut seen);
            // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
            if !meta.is_dir() {
                add_bytes(nodes, owner, bytes);
                continue;
            }
            let path = entry.path();
            if let Some(why) = kept_out(protection, &path) {
                // Not entered: the directory is counted as the entry it is, and
                // what is in it is not counted, which the directory it lies in
                // is told.
                add_bytes(nodes, owner, bytes);
                mark_short(nodes, owner);
                if let Some(dir) = dir_path(&path) {
                    withheld.push(Withheld { dir, why });
                }
                continue;
            }
            let below = level + 1;
            if below <= SURVEY_DEPTH && path.to_str().is_some() {
                let index = nodes.len();
                nodes.push(Node {
                    path: path.clone(),
                    parent: Some(owner),
                    size: bytes,
                    unread: false,
                    short: false,
                });
                pending.push((path, index, below));
            } else {
                add_bytes(nodes, owner, bytes);
                pending.push((path, owner, below));
            }
        }
    }
    Ok(())
}

/// Adds the size and the doubts of each node (that something could not be read,
/// that a protected place was not entered) to the node it lies in. A node comes
/// after the one it lies in, so the last is folded first.
fn fold_up(nodes: &mut [Node]) {
    for index in (0..nodes.len()).rev() {
        let Some(node) = nodes.get(index) else {
            continue;
        };
        let (size, unread, short, parent) = (node.size, node.unread, node.short, node.parent);
        if let Some(above) = parent.and_then(|parent| nodes.get_mut(parent)) {
            above.size = above.size.saturating_add(size);
            above.unread |= unread;
            above.short |= short;
        }
    }
}

/// The nearest listed node above `path`, by path components. Compared by path
/// and not by the nodes of one walk: when one scan root lies in another, a
/// directory is walked twice, and the copy that is listed may be of the other
/// walk than the one its listed parent is of.
fn listed_ancestor(nodes: &[Node], selected: &[usize], path: &Path) -> Option<usize> {
    selected
        .iter()
        .filter_map(|index| nodes.get(*index).map(|node| (*index, node)))
        .filter(|(_, node)| node.path != path && path.starts_with(&node.path))
        .max_by_key(|(_, node)| node.path.components().count())
        .map(|(index, _)| index)
}

/// The path as the domain holds a directory; `None` for one that is not UTF-8.
fn dir_path(path: &Path) -> Option<DirPath> {
    path.to_str().and_then(|text| DirPath::new(text).ok())
}

/// A root of the ledger as the census compares it.
struct RootAt {
    name: HoldingName,
    /// The root as written, which is what a warning shows.
    spelled: PathBuf,
    /// The root made canonical, which is what is compared and measured (the
    /// spelling when it could not be made canonical).
    real: PathBuf,
}

/// The roots of the ledger, and whether every one could be made canonical.
fn roots_of(holdings: &[(HoldingName, HoldingRoot)]) -> (Vec<RootAt>, bool) {
    let mut all_known = true;
    let roots = holdings
        .iter()
        .map(|(name, root)| {
            let spelled = PathBuf::from(root.as_str());
            let real = resolved(&spelled).unwrap_or_else(|_| {
                all_known = false;
                spelled.clone()
            });
            RootAt {
                name: name.clone(),
                spelled,
                real,
            }
        })
        .collect();
    (roots, all_known)
}

/// Where `dir` stands against the roots: under the deepest root that holds it,
/// or under none. Not known when a root could not be made canonical, because
/// the one that could not be might be the deepest.
fn placement_of(dir: &Path, roots: &[RootAt], all_known: bool) -> Placement {
    if !all_known {
        return Placement::Unknown;
    }
    roots
        .iter()
        .filter(|root| dir.starts_with(&root.real))
        .max_by_key(|root| root.real.components().count())
        .map_or(Placement::Outside, |root| {
            Placement::Held(root.name.clone())
        })
}

/// Where the root `root` stands: there and a plain directory, and apart from
/// every one of `others` (by name and canonical path), from every one of
/// `workspaces` (by key and canonical path) and from the guarded directories.
/// Blocks.
///
/// The root, and each path it is compared with, is made canonical the way a
/// keep is (as far as it exists), so a root written through a link is compared
/// as the place the link leads to. A root and another overlap when one path is
/// the other or contains it, by components; so do a root and a workspace, and a
/// workspace that is gone (its path cannot be resolved because nothing of it is
/// there) is passed over, since there is nothing of it to remove. A guarded directory the root is or
/// contains is overlapped; so is one the root lies inside, unless the
/// directory allows that ([`GuardedDir::allows_inside`]: the home does, since
/// that is where work copies are, and so does a guarded directory that is the
/// home or holds it). A path that cannot be made canonical makes
/// the answer unknown, not plain.
fn root_place_blocking(
    root: &Path,
    others: &[(HoldingName, PathBuf)],
    workspaces: &[(WorkspaceKey, PathBuf)],
    guarded: &[(GuardedDir, PathBuf)],
) -> RootPlace {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in root_place)"
    match std::fs::symlink_metadata(root) {
        Err(error) if is_absent(&error) => return RootPlace::Missing,
        Err(_) => return RootPlace::Unknown,
        // arch-lint: allow(no-sync-io) reason="is_dir of a Metadata already read; no I/O"
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return RootPlace::NotPlainDir;
        }
        Ok(_) => {}
    }
    let Ok(real) = resolved(root) else {
        return RootPlace::Unknown;
    };
    for (name, other) in others {
        let Ok(other) = resolved(other) else {
            return RootPlace::Unknown;
        };
        if real.starts_with(&other) || other.starts_with(&real) {
            return RootPlace::Overlaps(OverlapWith::Holding(name.clone()));
        }
    }
    for (key, workspace) in workspaces {
        let workspace = match resolved(workspace) {
            Ok(workspace) => workspace,
            // Nothing of the workspace is there to be removed with the root.
            Err(error) if is_absent(&error) => continue,
            Err(_) => return RootPlace::Unknown,
        };
        if real.starts_with(&workspace) || workspace.starts_with(&real) {
            return RootPlace::Overlaps(OverlapWith::Workspace(key.clone()));
        }
    }
    let mut homes = Vec::new();
    for (which, dir) in guarded {
        if which.allows_inside() {
            let Ok(home) = resolved(dir) else {
                return RootPlace::Unknown;
            };
            homes.push(home);
        }
    }
    for (which, dir) in guarded {
        let Ok(dir) = resolved(dir) else {
            return RootPlace::Unknown;
        };
        let holds_it = dir.starts_with(&real);
        // A guarded directory that is the home or holds it (a settings file
        // kept directly in the home) allows what the home allows, or every
        // work copy under the home would stay.
        let holds_home = homes.iter().any(|home| home.starts_with(&dir));
        let inside_it = real.starts_with(&dir) && !which.allows_inside() && !holds_home;
        if holds_it || inside_it {
            return RootPlace::Overlaps(OverlapWith::Guarded(*which));
        }
    }
    RootPlace::Plain
}

/// The state of a directory that was reported: there, gone, or not to be told.
fn state_of(dir: &DirPath) -> DirState {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in survey)"
    match std::fs::symlink_metadata(dir.as_str()) {
        Ok(_) => DirState::Present,
        Err(error) if is_absent(&error) => DirState::Gone,
        Err(_) => DirState::Unreadable,
    }
}

/// Walks one scan root, unless the domain says it must not be entered: the root
/// as written is asked, so that a root in a protected place is not even looked
/// up, and then the place it leads to, so that a link into one is not followed.
/// A root that is not entered is a [`Withheld`] and not an error. Blocks.
///
/// # Errors
///
/// What the file system said when the root could not be made canonical or
/// looked at.
fn walk_root(
    root: &CensusRoot,
    protection: &Protection,
    nodes: &mut Vec<Node>,
    withheld: &mut Vec<Withheld>,
) -> io::Result<()> {
    let spelled = Path::new(root.as_str());
    if let Some(why) = kept_out(protection, spelled) {
        withhold_root(spelled, why, withheld);
        return Ok(());
    }
    let real = resolved(spelled)?;
    if let Some(why) = kept_out(protection, &real) {
        withhold_root(spelled, why, withheld);
        return Ok(());
    }
    walk_into(&real, protection, nodes, withheld)
}

/// Records that the scan root as written was not entered, and why.
fn withhold_root(root: &Path, why: WithheldWhy, withheld: &mut Vec<Withheld>) {
    if let Some(dir) = dir_path(root) {
        withheld.push(Withheld { dir, why });
    }
}

/// Everything `survey` does. Blocks.
fn survey_blocking(
    scan: &[CensusRoot],
    protection: &Protection,
    holdings: &[(HoldingName, HoldingRoot)],
    top: NonZeroU16,
    reported: &[DirPath],
    at: Timestamp,
) -> Snapshot {
    let protection = made_canonical(protection);
    let mut unreadable: Vec<DirPath> = Vec::new();
    let mut withheld: Vec<Withheld> = Vec::new();
    let mut nodes: Vec<Node> = Vec::new();
    for root in scan {
        let walked = walk_root(root, &protection, &mut nodes, &mut withheld);
        if let Err(error) = walked {
            tracing::warn!(root = %root, %error, "a scan root of the census could not be read");
            if let Some(path) = dir_path(Path::new(root.as_str())) {
                unreadable.push(path);
            }
        }
    }
    fold_up(&mut nodes);

    // The largest first, a directory reached by two scan roots once.
    let mut ranked: Vec<(usize, &Node)> = nodes.iter().enumerate().collect();
    ranked.sort_by(|(_, x), (_, y)| y.size.cmp(&x.size).then_with(|| x.path.cmp(&y.path)));
    let mut named: HashSet<&Path> = HashSet::new();
    let selected: Vec<usize> = ranked
        .into_iter()
        .filter(|(_, node)| named.insert(node.path.as_path()))
        .map(|(index, _)| index)
        .take(usize::from(top.get()))
        .collect();
    let (roots, all_known) = roots_of(holdings);
    let placements: HashMap<usize, Placement> = selected
        .iter()
        .filter_map(|index| {
            let node = nodes.get(*index)?;
            Some((*index, placement_of(&node.path, &roots, all_known)))
        })
        .collect();

    let mut listed_dirs: Vec<(&Path, DirPath)> = Vec::new();
    let mut tops = Vec::new();
    for index in &selected {
        let (Some(node), Some(placement)) = (nodes.get(*index), placements.get(index)) else {
            continue;
        };
        let Some(dir) = dir_path(&node.path) else {
            continue;
        };
        listed_dirs.push((node.path.as_path(), dir.clone()));
        let above = listed_ancestor(&nodes, &selected, &node.path);
        // What lies below a root whose root is not listed is in the size of
        // that root, which the directory the root lies in is told by the root.
        let parent = above.and_then(|above| {
            let above_node = nodes.get(above)?;
            if let Placement::Held(name) = placement {
                let is_root = roots
                    .iter()
                    .any(|root| &root.name == name && root.real == node.path);
                let above_held = matches!(placements.get(&above), Some(Placement::Held(_)));
                if !is_root && !above_held {
                    return None;
                }
            }
            dir_path(&above_node.path)
        });
        if node.unread {
            unreadable.push(dir.clone());
        }
        if node.short {
            withheld.push(Withheld {
                dir: dir.clone(),
                why: WithheldWhy::ShortOfProtected,
            });
        }
        tops.push(TopDir {
            dir,
            size: Bytes::new(node.size),
            placement: placement.clone(),
            parent,
        });
    }

    let held = roots
        .iter()
        .map(|root| {
            // The place the spelling leads to is measured, as it is compared: a
            // root written as a link is the directory the link leads to.
            let size = match blocks_below(&root.real) {
                Ok(bytes) => Read::Got(Bytes::new(bytes)),
                Err(error) => {
                    tracing::warn!(root = %root.spelled.display(), %error, "a root could not be measured");
                    Read::Failed
                }
            };
            let inside_another = roots.iter().any(|other| {
                other.name != root.name
                    && other.real != root.real
                    && root.real.starts_with(&other.real)
            });
            let listed_itself = listed_dirs.iter().any(|(path, _)| *path == root.real);
            let within = if inside_another || listed_itself {
                None
            } else {
                listed_dirs
                    .iter()
                    .filter(|(path, _)| root.real.starts_with(path))
                    .max_by_key(|(path, _)| path.components().count())
                    .map(|(_, dir)| dir.clone())
            };
            HeldSize {
                holding: root.name.clone(),
                size,
                within,
            }
        })
        .collect();

    unreadable.sort();
    unreadable.dedup();
    withheld.sort();
    withheld.dedup();
    Snapshot {
        at,
        held,
        top: tops,
        unreadable,
        withheld,
        reported: reported
            .iter()
            .map(|dir| (dir.clone(), state_of(dir)))
            .collect(),
    }
}

impl DiskLedgerFs {
    /// Where `root` stands among `others`, the known `workspaces` and the
    /// `guarded` directories, as [`DiskLedgerProbe::root_place`] says it. A task
    /// that did not finish answers [`RootPlace::Unknown`].
    pub async fn root_place_with(
        &self,
        root: &HoldingRoot,
        others: &[(HoldingName, HoldingRoot)],
        workspaces: &[WorkspaceKey],
        guarded: &GuardedDirs,
    ) -> RootPlace {
        let root = PathBuf::from(root.as_str());
        let others: Vec<(HoldingName, PathBuf)> = others
            .iter()
            .map(|(name, other)| (name.clone(), PathBuf::from(other.as_str())))
            .collect();
        let workspaces: Vec<(WorkspaceKey, PathBuf)> = workspaces
            .iter()
            .map(|key| (key.clone(), PathBuf::from(key.as_str())))
            .collect();
        let guarded = guarded.0.clone();
        let placed = tokio::task::spawn_blocking(move || {
            root_place_blocking(&root, &others, &workspaces, &guarded)
        })
        .await;
        match placed {
            Ok(place) => place,
            Err(error) => {
                tracing::warn!(%error, "telling where a root stands did not finish");
                RootPlace::Unknown
            }
        }
    }
}

impl DiskLedgerProbe for DiskLedgerFs {
    async fn root_place(
        &self,
        root: &HoldingRoot,
        others: &[(HoldingName, HoldingRoot)],
        workspaces: &[WorkspaceKey],
    ) -> RootPlace {
        self.root_place_with(root, others, workspaces, &GuardedDirs::default())
            .await
    }

    async fn measure(&self, root: &HoldingRoot) -> Read<Bytes> {
        let path = PathBuf::from(root.as_str());
        let shown = path.clone();
        // A root written as a link is the place it leads to, as the census
        // measures it; the links below it are not followed.
        let measured = move || resolved(&path).and_then(|real| blocks_below(&real));
        match tokio::task::spawn_blocking(measured).await {
            Ok(Ok(bytes)) => Read::Got(Bytes::new(bytes)),
            Ok(Err(error)) => {
                tracing::warn!(root = %shown.display(), %error, "a root could not be measured");
                Read::Failed
            }
            Err(error) => {
                tracing::warn!(%error, "measuring a root did not finish");
                Read::Failed
            }
        }
    }

    async fn last_written(&self, root: &HoldingRoot) -> Read<LastWritten> {
        let path = PathBuf::from(root.as_str());
        let shown = path.clone();
        let newest = move || resolved(&path).and_then(|real| newest_below(&real));
        match tokio::task::spawn_blocking(newest).await {
            Ok(Ok(Some(time))) => Read::Got(LastWritten::At(timestamp(time))),
            Ok(Ok(None)) => Read::Got(LastWritten::Empty),
            Ok(Err(error)) => {
                tracing::warn!(root = %shown.display(), %error, "when a root was last written could not be read");
                Read::Failed
            }
            Err(error) => {
                tracing::warn!(%error, "reading when a root was last written did not finish");
                Read::Failed
            }
        }
    }

    async fn keep_relation(&self, root: &HoldingRoot, keeps: &[Keep]) -> Vec<KeepRelation> {
        if keeps.is_empty() {
            return Vec::new();
        }
        let root = PathBuf::from(root.as_str());
        let paths: Vec<PathBuf> = keeps
            .iter()
            .map(|keep| PathBuf::from(keep.path().as_str()))
            .collect();
        let count = paths.len();
        let relations = tokio::task::spawn_blocking(move || match resolved(&root) {
            // A root that cannot be read cannot be compared with a keep.
            Err(_) => vec![KeepRelation::Unknown; paths.len()],
            Ok(real) => paths
                .iter()
                .map(|keep| keep_relation_of(&real, keep))
                .collect::<Vec<_>>(),
        })
        .await;
        // A task that did not finish answers nothing, and nothing is Unknown,
        // which keeps the root.
        relations.unwrap_or_else(|_| vec![KeepRelation::Unknown; count])
    }

    async fn survey(
        &self,
        scan: &[CensusRoot],
        protection: &Protection,
        holdings: &[(HoldingName, HoldingRoot)],
        top: NonZeroU16,
        reported: &[DirPath],
        at: Timestamp,
    ) -> Snapshot {
        let (scan_owned, holdings_owned, reported_owned) =
            (scan.to_vec(), holdings.to_vec(), reported.to_vec());
        let protection_owned = protection.clone();
        let walked = tokio::task::spawn_blocking(move || {
            survey_blocking(
                &scan_owned,
                &protection_owned,
                &holdings_owned,
                top,
                &reported_owned,
                at,
            )
        })
        .await;
        match walked {
            Ok(snapshot) => snapshot,
            Err(error) => {
                tracing::warn!(%error, "the census walk did not finish");
                Snapshot {
                    at,
                    held: holdings
                        .iter()
                        .map(|(name, _)| HeldSize {
                            holding: name.clone(),
                            size: Read::Failed,
                            within: None,
                        })
                        .collect(),
                    top: Vec::new(),
                    unreadable: scan
                        .iter()
                        .filter_map(|root| dir_path(Path::new(root.as_str())))
                        .collect(),
                    withheld: Vec::new(),
                    reported: reported
                        .iter()
                        .map(|dir| (dir.clone(), DirState::Unreadable))
                        .collect(),
                }
            }
        }
    }
}
