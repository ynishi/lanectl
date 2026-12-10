//! The census walk of the file system: the largest directories under the scan
//! roots.
//!
//! ```text
//!   survey(scan, protection, top, reported, at)
//!       scan roots ──resolve──> one walk each ──> a node for each directory down to SURVEY_DEPTH
//!                                 (the bytes of deeper directories and of files are the node they lie in)
//!       before a root or a directory is entered: entrance(protection.standing_of(path)), the domain's
//!                                 judgement; a place it keeps out of is not entered, and is a Withheld
//!       nodes ──fold sizes up──> the `top` largest ──> TopDir { size, nearest listed ancestor }
//!       each reported directory ──symlink_metadata──> DirState
//! ```
//!
//! # Invariants
//!
//! - It only reads, and follows no link: a link is counted as the link, and a
//!   link to a directory is not entered. The one link that is followed is the
//!   spelling of a scan root, which is made canonical as far as it exists, so
//!   that two spellings of one place compare as one.
//! - A size counts the blocks a file takes (`blocks * 512`), not its length, so
//!   a sparse disk image counts what it takes. A file with several hard links
//!   is counted once in each walk of a scan root.
//! - An entry that is gone between the listing and the look is passed over, as
//!   a build removes files as it goes.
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
//!   directory lies in which. The domain gets values for it.
//! - A directory whose name is not UTF-8 cannot be a [`DirPath`]: it is not
//!   listed, and its size is counted in the listed directory it lies in.
//! - The file system is read on tokio's blocking pool. A task that did not
//!   finish answers a snapshot that says every scan root and reported
//!   directory could not be read, never an empty answer.

use core::num::NonZeroU16;
use std::collections::HashSet;
use std::fs::Metadata;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use super::workspace_fs::{canonical_protection, is_absent, resolved};
use crate::app::ports::DiskLedgerProbe;
use crate::domain::census::{
    CensusRoot, DirPath, DirState, Entrance, Protection, Snapshot, TopDir, Withheld, WithheldWhy,
    entrance,
};
use crate::domain::health::Bytes;
use crate::domain::time::Timestamp;

/// How many levels below a scan root a directory can be listed by the census:
/// the scan root is level 0. What lies deeper is counted in the listed
/// directory it lies in.
pub const SURVEY_DEPTH: usize = 3;

/// What a block counts, in bytes, whatever the size of a block of the file
/// system: the unit of `st_blocks`.
const BLOCK_BYTES: u64 = 512;

/// Walks the file system for the census.
#[derive(Debug, Clone, Copy, Default)]
pub struct DiskLedgerFs;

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
    // A file with more than one link is counted once in the walk, so that a
    // directory and the one it lies in agree.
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
    top: NonZeroU16,
    reported: &[DirPath],
    at: Timestamp,
) -> Snapshot {
    let protection = canonical_protection(protection);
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

    let mut tops = Vec::new();
    for index in &selected {
        let Some(node) = nodes.get(*index) else {
            continue;
        };
        let Some(dir) = dir_path(&node.path) else {
            continue;
        };
        let parent = listed_ancestor(&nodes, &selected, &node.path)
            .and_then(|above| nodes.get(above))
            .and_then(|above| dir_path(&above.path));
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
            parent,
        });
    }

    unreadable.sort();
    unreadable.dedup();
    withheld.sort();
    withheld.dedup();
    Snapshot {
        at,
        top: tops,
        unreadable,
        withheld,
        reported: reported
            .iter()
            .map(|dir| (dir.clone(), state_of(dir)))
            .collect(),
    }
}

impl DiskLedgerProbe for DiskLedgerFs {
    async fn survey(
        &self,
        scan: &[CensusRoot],
        protection: &Protection,
        top: NonZeroU16,
        reported: &[DirPath],
        at: Timestamp,
    ) -> Snapshot {
        let (scan_owned, reported_owned) = (scan.to_vec(), reported.to_vec());
        let protection_owned = protection.clone();
        let walked = tokio::task::spawn_blocking(move || {
            survey_blocking(&scan_owned, &protection_owned, top, &reported_owned, at)
        })
        .await;
        match walked {
            Ok(snapshot) => snapshot,
            Err(error) => {
                tracing::warn!(%error, "the census walk did not finish");
                Snapshot {
                    at,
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
